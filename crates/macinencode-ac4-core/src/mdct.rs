//! 长帧的正向 MDCT 与 KBD 窗（`TS103190-1:v1.4.1:5.5.2`、`TS103190-1:v1.4.1:5.5.3`）。
//!
//! 解码器的 IMDCT（Pseudocode 60–63，窗取 1）等价于
//! `x[n] = (1/N) Σ_k X[k] cos(π/N · (n + 1/2 + N/2)(k + 1/2))`，`n = 0..2N`。前半块乘 `KBD_LEFT`，
//! 后半块留到下一块乘 `KBD_RIGHT` 后重叠相加（Pseudocode 64）。与之配对的正变换是
//! `X[k] = 2 Σ_n w[n] x[n] cos(π/N · (n + 1/2 + N/2)(k + 1/2))`，`w` 是完整的 KBD 窗。KBD 窗满足
//! Princen–Bradley 条件，系数 2 补回重叠相加后的一半幅度。两者都由测试对照规范伪代码核对。
//!
//! M1 每帧只有一个长块：`N = 2048`，KBD 窗的 α 为 3（表 186）。前后块等长，左右半窗都不截短。
//! 第 i 块覆盖输入采样 `[(i − 1)N, (i + 1)N)` 时，解码器的第 i 个输出块重建 `[(i − 1)N, iN)`，
//! 所以这一步带来 N 个采样的延迟；首块之前的输入按零处理由调用方负责。
//!
//! 实现是 Pseudocode 60–63 的转置：折叠、乘旋转因子、N/2 点复数 FFT、再乘旋转因子。运算只用 IEEE 754 的
//! 基本运算和 `libm`，不依赖平台数学库（ADR-0002 第 7 条）。

use core::f64::consts::PI;

/// 长块的谱线数 N（`TS103190-1:v1.4.1:5.5.2.1`）。
pub const LONG_BLOCK_LINES: usize = 2048;

/// 长块的窗长 2N。
pub const LONG_BLOCK_WINDOW: usize = 4096;

/// FFT 点数 N/2。
const FFT_POINTS: usize = 1024;

/// 长块 KBD 窗的 α（`TS103190-1:v1.4.1:5.5.3` 表 186）。
const KBD_ALPHA: f64 = 3.0;

/// I0 级数的项数。自变量为 3π 时，第 40 项与首项之比已小于 1e-30；项数固定，结果不随收敛判断变化。
const BESSEL_TERMS: u32 = 60;

/// 复数，用于 FFT、旋转因子和 QMF 子带样本。
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Complex {
    pub(crate) re: f64,
    pub(crate) im: f64,
}

impl Complex {
    pub(crate) const ZERO: Self = Self { re: 0.0, im: 0.0 };

    /// `exp(i · angle)`。
    pub(crate) fn from_angle(angle: f64) -> Self {
        Self {
            re: libm::cos(angle),
            im: libm::sin(angle),
        }
    }

    pub(crate) fn plus(self, other: Self) -> Self {
        Self {
            re: self.re + other.re,
            im: self.im + other.im,
        }
    }

    fn minus(self, other: Self) -> Self {
        Self {
            re: self.re - other.re,
            im: self.im - other.im,
        }
    }

    pub(crate) fn times(self, other: Self) -> Self {
        Self {
            re: self.re * other.re - self.im * other.im,
            im: self.re * other.im + self.im * other.re,
        }
    }

    pub(crate) fn conj(self) -> Self {
        Self {
            re: self.re,
            im: -self.im,
        }
    }
}

/// 长帧的正向 MDCT。构造时算好 KBD 窗和旋转因子，之后逐块复用。
#[derive(Debug, Clone)]
pub struct LongFrameMdct {
    /// `KBD_LEFT(N, n)`，`n = 0..N`。右半窗 `KBD_RIGHT(N, N + m)` 等于 `KBD_LEFT(N, N − 1 − m)`。
    window: Vec<f64>,
    /// Pseudocode 60 中 `xcos1[k] + j·xsin1[k]` 的共轭，`k = 0..N/2`。
    twiddles: Vec<Complex>,
    /// FFT 的 `exp(−2πi t / (N/2))`，`t = 0..N/4`。
    fft: Fft<FFT_POINTS>,
}

impl Default for LongFrameMdct {
    fn default() -> Self {
        Self::new()
    }
}

impl LongFrameMdct {
    /// 算好 KBD 窗和旋转因子。
    #[must_use]
    pub fn new() -> Self {
        let lines = to_f64(LONG_BLOCK_LINES);
        // xcos1[k] = −cos(2π(8k + 1) / 16N)，xsin1[k] = −sin(2π(8k + 1) / 16N)（Pseudocode 60）。
        let twiddles = (0..FFT_POINTS)
            .map(|k| {
                let angle = 2.0 * PI * (8.0 * to_f64(k) + 1.0) / (16.0 * lines);
                let c1 = Complex::from_angle(angle);
                Complex {
                    re: -c1.re,
                    im: -c1.im,
                }
                .conj()
            })
            .collect();
        Self {
            window: kbd_left_window(),
            twiddles,
            fft: Fft::new(),
        }
    }

    /// 对一个长块加窗并做 MDCT，返回 N 条谱线，即解码器 IMDCT 的输入 `X[k]`。
    ///
    /// `block` 是该块覆盖的 2N 个输入采样，前半与上一块的后半重叠。
    #[must_use]
    pub fn forward(&self, block: &[f64; LONG_BLOCK_WINDOW]) -> [f64; LONG_BLOCK_LINES] {
        // 加窗：前半乘 KBD_LEFT，后半乘 KBD_RIGHT。
        let mut windowed = [0.0; LONG_BLOCK_WINDOW];
        let (head, tail) = windowed.split_at_mut(LONG_BLOCK_LINES);
        let (first, second) = block.split_at(LONG_BLOCK_LINES);
        for ((out, sample), weight) in head.iter_mut().zip(first).zip(&self.window) {
            *out = sample * weight;
        }
        for ((out, sample), weight) in tail.iter_mut().zip(second).zip(self.window.iter().rev()) {
            *out = sample * weight;
        }

        // 折叠：Pseudocode 63 的转置。把 2N 个采样分成四个 N/2 的四分之一块 u0–u3，每块交替取偶数位和奇数位：
        // yr[m] = u1偶[m] − u0奇[N/4 − 1 − m]，yr[N/4 + m] = u2偶[m] + u3奇[N/4 − 1 − m]，
        // yi[m] = −u3偶[m] − u2奇[N/4 − 1 − m]，yi[N/4 + m] = u0偶[m] − u1奇[N/4 − 1 − m]。
        let (front, back) = windowed.split_at(LONG_BLOCK_LINES);
        let (u0, u1) = front.split_at(FFT_POINTS);
        let (u2, u3) = back.split_at(FFT_POINTS);
        let even = |quarter: &[f64]| quarter.iter().step_by(2).copied().collect::<Vec<_>>();
        let odd_reversed = |quarter: &[f64]| {
            quarter
                .iter()
                .skip(1)
                .step_by(2)
                .rev()
                .copied()
                .collect::<Vec<_>>()
        };
        let real = even(u1)
            .into_iter()
            .zip(odd_reversed(u0))
            .map(|(a, b)| a - b)
            .chain(
                even(u2)
                    .into_iter()
                    .zip(odd_reversed(u3))
                    .map(|(a, b)| a + b),
            );
        let imaginary = even(u3)
            .into_iter()
            .zip(odd_reversed(u2))
            .map(|(a, b)| -a - b)
            .chain(
                even(u0)
                    .into_iter()
                    .zip(odd_reversed(u1))
                    .map(|(a, b)| a - b),
            );
        // Pseudocode 62 的转置：乘 xcos1 + j·xsin1 的共轭。
        let folded = real
            .zip(imaginary)
            .zip(&self.twiddles)
            .map(|((re, im), twiddle)| Complex { re, im }.times(*twiddle))
            .collect();

        // Pseudocode 61 是不归一化的逆 FFT，转置为正向 FFT；Pseudocode 60 的转置再乘一次共轭旋转因子。
        let transformed = self.fft.transform(folded);
        let mut lines = [0.0; LONG_BLOCK_LINES];
        let rotated = || {
            transformed
                .iter()
                .zip(&self.twiddles)
                .map(|(value, twiddle)| value.times(*twiddle))
        };
        // X[2k] 取虚部，X[N − 1 − 2k] 取实部。IMDCT 的 1/N 与正变换的 N 相消，只剩系数 2。
        for (line, value) in lines.iter_mut().step_by(2).zip(rotated()) {
            *line = 2.0 * value.im;
        }
        for (line, value) in lines.iter_mut().skip(1).step_by(2).rev().zip(rotated()) {
            *line = 2.0 * value.re;
        }
        lines
    }

    /// 单个谱块经 IMDCT 和左右 KBD 窗后的贡献，重叠相加由调用方完成。
    /// 逆 FFT 使用共轭正变换，展开顺序与 Pseudocode 63 一致（`TS103190-1:v1.4.1:5.5.2`）。
    #[cfg(feature = "spec-tables")]
    pub(crate) fn inverse_windowed(&self, lines: &[f64; LONG_BLOCK_LINES]) -> Vec<f64> {
        let folded = lines
            .iter()
            .step_by(2)
            .zip(lines.iter().rev().step_by(2))
            .zip(&self.twiddles)
            .map(|((&even, &odd), t)| Complex { re: odd, im: -even }.times(*t))
            .collect();
        let rotated: Vec<_> = self
            .fft
            .transform(folded)
            .into_iter()
            .zip(&self.twiddles)
            .map(|(z, t)| z.times(*t).conj())
            .collect();
        let (front, back) = rotated.split_at(FFT_POINTS / 2);
        let first = back
            .iter()
            .zip(front.iter().rev())
            .flat_map(|(b, f)| [b.im, -f.re]);
        let second = front
            .iter()
            .zip(back.iter().rev())
            .flat_map(|(f, b)| [f.re, -b.im]);
        let third = back
            .iter()
            .zip(front.iter().rev())
            .flat_map(|(b, f)| [b.re, -f.im]);
        let fourth = front
            .iter()
            .zip(back.iter().rev())
            .flat_map(|(f, b)| [-f.im, b.re]);
        first
            .chain(second)
            .chain(third)
            .chain(fourth)
            .zip(self.window.iter().chain(self.window.iter().rev()))
            .map(|(v, w)| v * w / to_f64(LONG_BLOCK_LINES))
            .collect()
    }
}

/// 预计算旋转因子的基 2 Stockham 正向 FFT，不归一化。MDCT、局部细化的频带分析和 QMF 分析分别使用 1024、2048 和 128 点。
#[derive(Debug, Clone)]
pub(crate) struct Fft<const POINTS: usize> {
    twiddles: Vec<Complex>,
}

impl<const POINTS: usize> Fft<POINTS> {
    pub(crate) fn new() -> Self {
        const {
            assert!(POINTS.is_power_of_two());
        }
        Self {
            twiddles: (0..POINTS / 2)
                .map(|t| Complex::from_angle(-2.0 * PI * to_f64(t) / to_f64(POINTS)))
                .collect(),
        }
    }

    pub(crate) fn transform(&self, mut values: Vec<Complex>) -> Vec<Complex> {
        assert_eq!(values.len(), POINTS);
        let mut scratch = vec![Complex::ZERO; values.len()];
        let mut stride = 1;
        while stride < POINTS {
            let (lower, upper) = values.split_at(POINTS / 2);
            let pairs = lower
                .chunks_exact(stride)
                .zip(upper.chunks_exact(stride))
                .zip(scratch.chunks_exact_mut(stride.saturating_mul(2)))
                .zip(self.twiddles.iter().step_by(stride));
            for (((first, second), out), twiddle) in pairs {
                let (sums, differences) = out.split_at_mut(stride);
                let butterflies = first.iter().zip(second).zip(sums).zip(differences);
                for (((a, b), sum), difference) in butterflies {
                    *sum = a.plus(*b);
                    *difference = a.minus(*b).times(*twiddle);
                }
            }
            core::mem::swap(&mut values, &mut scratch);
            stride = stride.saturating_mul(2);
        }
        values
    }
}

/// 长块的左半 KBD 窗 `KBD_LEFT(N, n)`，`n = 0..N`（`TS103190-1:v1.4.1:5.5.3`）：
/// `sqrt(Σ_{p=0}^{n} W(N, p, α) / Σ_{p=0}^{N} W(N, p, α))`，其中
/// `W(N, p, α) = I0(πα · sqrt(1 − (2p/N − 1)²)) / I0(πα)`。
fn kbd_left_window() -> Vec<f64> {
    let lines = to_f64(LONG_BLOCK_LINES);
    let denominator = bessel_i0(PI * KBD_ALPHA);
    let kernel: Vec<f64> = (0..=LONG_BLOCK_LINES)
        .map(|p| {
            let position = 2.0 * to_f64(p) / lines - 1.0;
            let radius = (1.0 - position * position).max(0.0).sqrt();
            bessel_i0(PI * KBD_ALPHA * radius) / denominator
        })
        .collect();
    let total: f64 = kernel.iter().sum();
    let mut running = 0.0;
    kernel
        .iter()
        .take(LONG_BLOCK_LINES)
        .map(|weight| {
            running += weight;
            (running / total).sqrt()
        })
        .collect()
}

/// 第一类零阶修正 Bessel 函数 `I0(x) = Σ_k ((x/2)^k / k!)²`（`TS103190-1:v1.4.1:5.5.3`），取固定项数。
fn bessel_i0(x: f64) -> f64 {
    let half = x / 2.0;
    let mut term = 1.0;
    let mut sum = 1.0;
    for k in 1..=BESSEL_TERMS {
        let ratio = half / f64::from(k);
        term *= ratio * ratio;
        sum += term;
    }
    sum
}

/// 小于 2^32 的计数转成 f64，没有舍入。
fn to_f64(value: usize) -> f64 {
    f64::from(u32::try_from(value).unwrap_or(u32::MAX))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    const N: usize = LONG_BLOCK_LINES;

    fn at(values: &[f64], index: usize) -> f64 {
        *values.get(index).expect("下标在范围内")
    }

    fn add(left: usize, right: usize) -> usize {
        left.checked_add(right).expect("不溢出")
    }

    fn sub(left: usize, right: usize) -> usize {
        left.checked_sub(right).expect("不下溢")
    }

    /// 确定性的伪随机采样，[-1, 1) 内。
    fn noise(seed: u64, count: usize) -> Vec<f64> {
        let mut state = seed;
        (0..count)
            .map(|_| {
                state = state
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407);
                let high = u32::try_from(state.wrapping_shr(32)).expect("高 32 位");
                f64::from(high) / 2_147_483_648.0 - 1.0
            })
            .collect()
    }

    fn block_of(samples: &[f64]) -> [f64; LONG_BLOCK_WINDOW] {
        samples.try_into().expect("一块 4096 个采样")
    }

    /// 40 位十进制下计算的 `KBD_LEFT(2048, n)`，α = 3。
    #[test]
    fn kbd_window_matches_high_precision_values() {
        let window = kbd_left_window();
        assert_eq!(window.len(), N);
        let reference = [
            (0, 0.000_861_828_587_606_687_2),
            (1, 0.001_232_090_357_859_823),
            (511, 0.230_299_128_538_473_06),
            (1023, 0.706_677_799_439_332_1),
            (1024, 0.707_535_502_840_375_6),
            (1536, 0.973_119_885_417_218_2),
            (2046, 0.999_999_240_976_387),
            (2047, 0.999_999_628_625_673_8),
        ];
        for (index, expected) in reference {
            let value = at(&window, index);
            assert!((value - expected).abs() < 1e-14, "n = {index}: {value}");
        }
    }

    #[test]
    fn kbd_window_satisfies_princen_bradley() {
        let window = kbd_left_window();
        let deviation = window
            .iter()
            .zip(window.iter().rev())
            .map(|(left, mirrored)| (left * left + mirrored * mirrored - 1.0).abs())
            .fold(0.0, f64::max);
        // 两个半窗来自 2048 项累加和的不同前缀，舍入误差在 1e-15 量级（实测 1.8e-15）。
        assert!(deviation < 4e-15, "{deviation:e}");
        assert!(window.windows(2).all(|pair| at(pair, 0) < at(pair, 1)));
    }

    #[test]
    fn fft_matches_the_direct_transform() {
        let mdct = LongFrameMdct::new();
        let samples = noise(1, FFT_POINTS.checked_mul(2).expect("不溢出"));
        let (pairs, rest) = samples.as_chunks::<2>();
        assert!(rest.is_empty());
        let input: Vec<Complex> = pairs.iter().map(|&[re, im]| Complex { re, im }).collect();
        let fast = mdct.fft.transform(input.clone());
        // 只核对部分频点，直接求和每点需要 N/2 次复数乘法。
        for k in (0..FFT_POINTS).step_by(37) {
            let direct = input
                .iter()
                .enumerate()
                .fold(Complex::ZERO, |total, (n, value)| {
                    let turns = n.checked_mul(k).expect("不溢出").checked_rem(FFT_POINTS);
                    let angle = -2.0 * PI * to_f64(turns.expect("除数非零")) / to_f64(FFT_POINTS);
                    total.plus(value.times(Complex::from_angle(angle)))
                });
            let value = *fast.get(k).expect("频点");
            assert!((value.re - direct.re).abs() < 1e-11 && (value.im - direct.im).abs() < 1e-11);
        }
    }

    /// 与直接定义 `X[k] = 2 Σ w[n] x[n] cos(π/N · (n + 1/2 + N/2)(k + 1/2))` 一致。
    #[test]
    fn forward_matches_the_direct_definition() {
        let mdct = LongFrameMdct::new();
        let block = block_of(&noise(2, LONG_BLOCK_WINDOW));
        let fast = mdct.forward(&block);
        let window = kbd_left_window();
        let windowed: Vec<f64> = block
            .iter()
            .zip(window.iter().chain(window.iter().rev()))
            .map(|(sample, weight)| sample * weight)
            .collect();
        // cos(π (2n + 1 + N)(2k + 1) / 4N) 只取决于 (2n + 1 + N)(2k + 1) 对 8N 的余数。
        let period = N.checked_mul(8).expect("不溢出");
        let cosines: Vec<f64> = (0..period)
            .map(|m| libm::cos(PI * to_f64(m) / to_f64(N.checked_mul(4).expect("不溢出"))))
            .collect();
        for (k, value) in fast.iter().enumerate().step_by(5) {
            let odd_k = add(k.checked_mul(2).expect("不溢出"), 1);
            let direct = windowed.iter().enumerate().fold(0.0, |total, (n, sample)| {
                let phase = add(add(n.checked_mul(2).expect("不溢出"), 1), N)
                    .checked_mul(odd_k)
                    .and_then(|product| product.checked_rem(period))
                    .expect("不溢出");
                total + sample * at(&cosines, phase)
            });
            assert!((value - 2.0 * direct).abs() < 1e-10, "k = {k}");
        }
    }

    /// 按 Pseudocode 60–64 写的长块 IMDCT 与重叠相加，每块输出 N 个采样。
    pub(crate) struct ReferenceDecoder {
        window: Vec<f64>,
        overlap: Vec<f64>,
    }

    impl ReferenceDecoder {
        pub(crate) fn new() -> Self {
            Self {
                window: kbd_left_window(),
                overlap: vec![0.0; N],
            }
        }

        pub(crate) fn decode(&mut self, lines: &[f64; N]) -> Vec<f64> {
            let half = N / 2;
            let quarter = N / 4;
            let size = to_f64(N);
            let c1: Vec<Complex> = (0..half)
                .map(|k| {
                    let angle = 2.0 * PI * (8.0 * to_f64(k) + 1.0) / (16.0 * size);
                    Complex {
                        re: -libm::cos(angle),
                        im: -libm::sin(angle),
                    }
                })
                .collect();
            let c = |k: usize| *c1.get(k).expect("下标在范围内");
            // Pseudocode 60
            let z_in: Vec<Complex> = (0..half)
                .map(|k| {
                    let x_odd = at(lines, sub(sub(N, k.checked_mul(2).expect("不溢出")), 1));
                    let x_even = at(lines, k.checked_mul(2).expect("不溢出"));
                    Complex {
                        re: x_odd * c(k).re - x_even * c(k).im,
                        im: x_even * c(k).re + x_odd * c(k).im,
                    }
                })
                .collect();
            // Pseudocode 61，直接求和
            let roots: Vec<Complex> = (0..half)
                .map(|t| Complex::from_angle(2.0 * PI * to_f64(t) / to_f64(half)))
                .collect();
            let z: Vec<Complex> = (0..half)
                .map(|n| {
                    z_in.iter()
                        .enumerate()
                        .fold(Complex::ZERO, |total, (k, value)| {
                            let turns = k.checked_mul(n).and_then(|p| p.checked_rem(half));
                            let root = *roots.get(turns.expect("不溢出")).expect("下标在范围内");
                            total.plus(value.times(root))
                        })
                })
                .collect();
            // Pseudocode 62
            let y: Vec<Complex> = z
                .iter()
                .enumerate()
                .map(|(n, value)| Complex {
                    re: (value.re * c(n).re - value.im * c(n).im) / size,
                    im: (value.im * c(n).re + value.re * c(n).im) / size,
                })
                .collect();
            let yr = |n: usize| y.get(n).expect("下标在范围内").re;
            let yi = |n: usize| y.get(n).expect("下标在范围内").im;
            let w = |n: usize| at(&self.window, n);
            // Pseudocode 63
            let mut x = vec![0.0; N.checked_mul(2).expect("不溢出")];
            let mut set = |index: usize, value: f64| {
                *x.get_mut(index).expect("下标在范围内") = value;
            };
            for n in 0..quarter {
                let n2 = n.checked_mul(2).expect("不溢出");
                let back = |base: usize| sub(sub(base, n), 1);
                set(n2, yi(add(quarter, n)) * w(n2));
                set(add(n2, 1), -yr(back(quarter)) * w(add(n2, 1)));
                set(add(half, n2), yr(n) * w(add(half, n2)));
                set(
                    add(add(half, n2), 1),
                    -yi(back(half)) * w(add(add(half, n2), 1)),
                );
                set(add(N, n2), yr(add(quarter, n)));
                set(add(add(N, n2), 1), -yi(back(quarter)));
                set(add(add(N, half), n2), -yi(n));
                set(add(add(add(N, half), n2), 1), yr(back(half)));
            }
            // Pseudocode 64，N = Nprev = Nfull，右半窗 KBD_RIGHT(N, N + n) = KBD_LEFT(N, N − 1 − n)。
            for (sample, weight) in self.overlap.iter_mut().zip(self.window.iter().rev()) {
                *sample *= weight;
            }
            let (first, second) = x.split_at(N);
            let pcm: Vec<f64> = self.overlap.iter().zip(first).map(|(a, b)| a + b).collect();
            self.overlap = second.to_vec();
            pcm
        }
    }

    /// 规范的 IMDCT 与重叠相加重建输入：第 i 块覆盖 `[(i − 1)N, (i + 1)N)` 时，第 i 个输出块是
    /// `[(i − 1)N, iN)`，延迟 N 个采样。
    #[test]
    fn reference_imdct_reconstructs_the_input() {
        let mdct = LongFrameMdct::new();
        let mut decoder = ReferenceDecoder::new();
        let frames = 3;
        let signal = noise(3, N.checked_mul(frames).expect("不溢出"));
        // 前后各补 N 个零：首块覆盖 [−N, N)，末块排空重叠。
        let padded: Vec<f64> = core::iter::repeat_n(0.0, N)
            .chain(signal.iter().copied())
            .chain(core::iter::repeat_n(0.0, N))
            .collect();
        let mut output = Vec::new();
        for start in (0..=frames).map(|block| block.checked_mul(N).expect("不溢出")) {
            let window = padded
                .get(start..add(start, LONG_BLOCK_WINDOW))
                .expect("块范围");
            output.extend(decoder.decode(&mdct.forward(&block_of(window))));
        }
        let (silence, reconstructed) = output.split_at(N);
        assert!(silence.iter().all(|sample| sample.abs() < 1e-12));
        assert_eq!(reconstructed.len(), signal.len());
        for (index, (out, expected)) in reconstructed.iter().zip(&signal).enumerate() {
            assert!(
                (out - expected).abs() < 1e-12,
                "采样 {index}: {out} != {expected}"
            );
        }
    }

    #[cfg(feature = "spec-tables")]
    #[test]
    fn inverse_windowed_matches_both_halves_of_the_reference_imdct() {
        let lines: [f64; N] = noise(73, N).try_into().unwrap();
        let mut reference = ReferenceDecoder::new();
        let mut expected = reference.decode(&lines);
        expected.extend(reference.decode(&[0.0; N]));
        let actual = LongFrameMdct::new().inverse_windowed(&lines);
        assert_eq!(actual.len(), expected.len());
        assert!(
            actual
                .iter()
                .zip(expected)
                .all(|(a, b)| (a - b).abs() < 1e-12)
        );
    }

    #[test]
    fn forward_is_deterministic_and_maps_silence_to_zero() {
        let mdct = LongFrameMdct::new();
        let block = block_of(&noise(4, LONG_BLOCK_WINDOW));
        assert_eq!(mdct.forward(&block), mdct.forward(&block));
        assert_eq!(
            LongFrameMdct::default().forward(&block),
            mdct.forward(&block)
        );
        assert!(
            mdct.forward(&[0.0; LONG_BLOCK_WINDOW])
                .iter()
                .all(|line| *line == 0.0)
        );
    }
}
