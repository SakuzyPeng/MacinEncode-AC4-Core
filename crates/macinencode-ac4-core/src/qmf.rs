//! 64 子带的复数 QMF 分析滤波器组（`TS103190-1:v1.4.1:5.7.3`），供 M3 估计 A-JOC 参数（ADR-0008 第 6 条）。
//!
//! 按伪代码 65，每个时隙把 64 个新采样倒序送入 640 点的状态 `qmf_filt`，时隙之间保留 576 个旧采样。状态乘以
//! QMF 窗 QWIN（表 D.3）后折叠为 128 点的 `u`，子带样本为
//! `Q[sb] = Σ_{n=0}^{127} u[n] · exp(jπ/128 · (sb + 1/2)(2n − 1))`。
//! 调制改写成 128 点正向 FFT：`Q[sb] = exp(−jπ(sb + 1/2)/128) · conj(F[sb])`，`F` 是 `u[n] · exp(−jπn/128)`
//! 的变换。测试按伪代码逐项求和核对。

use crate::mdct::{Complex, Fft};
use crate::tables::QWIN;
use core::f64::consts::PI;

/// QMF 子带数 `num_qmf_subbands`，也是每个时隙送入的新采样数（`TS103190-1:v1.4.1:5.7.3.2`）。
pub(crate) const QMF_SUBBANDS: usize = 64;

/// QMF 窗的系数个数 `num_qmf_win_coef`。
const WINDOW: usize = 640;

/// 时隙之间保留在 `qmf_filt` 中的旧采样数。
pub(crate) const HISTORY: usize = 576;

/// 折叠后 `u` 的长度 `2 × num_qmf_subbands`。
const FOLDED: usize = 128;

const _: () = assert!(HISTORY + QMF_SUBBANDS == WINDOW && FOLDED == 2 * QMF_SUBBANDS);

/// 一路信号的 QMF 分析状态。由零状态开始，等价于在首个时隙之前补零。
#[derive(Debug, Clone)]
pub(crate) struct QmfAnalysis {
    /// `qmf_filt`：最近送入的 640 个采样，序号越大越旧。
    filter: Box<[f64; WINDOW]>,
    fft: Fft<FOLDED>,
    /// `exp(−jπn/128)`，`n = 0..128`。
    pre: Vec<Complex>,
    /// `exp(−jπ(sb + 1/2)/128)`，`sb = 0..64`。
    post: Vec<Complex>,
}

impl QmfAnalysis {
    pub(crate) fn new() -> Self {
        let angle = |numerator: f64| Complex::from_angle(-PI * numerator / 128.0);
        Self {
            filter: Box::new([0.0; WINDOW]),
            fft: Fft::new(),
            pre: (0..FOLDED).map(|n| angle(n as f64)).collect(),
            post: (0..QMF_SUBBANDS).map(|sb| angle(sb as f64 + 0.5)).collect(),
        }
    }

    /// 送入一个时隙按时间顺序排列的 64 个新采样，返回各子带的样本 `Q[sb]`。
    pub(crate) fn slot(&mut self, samples: &[f64; QMF_SUBBANDS]) -> [Complex; QMF_SUBBANDS] {
        self.filter.copy_within(..HISTORY, QMF_SUBBANDS);
        // qmf_filt[sb] = pcm[63 − sb]：最新的采样在序号 0。
        for (state, &sample) in self.filter.iter_mut().zip(samples.iter().rev()) {
            *state = sample;
        }
        // u[n] = Σ_k z[n + 128k]，按 k 递增的顺序累加。
        let mut folded = [0.0; FOLDED];
        let (windows, _) = QWIN.as_chunks::<FOLDED>();
        let (states, _) = self.filter.as_chunks::<FOLDED>();
        for (window, state) in windows.iter().zip(states) {
            for ((u, &coefficient), &sample) in folded.iter_mut().zip(window).zip(state) {
                *u += sample * coefficient;
            }
        }
        let rotated = folded
            .iter()
            .zip(&self.pre)
            .map(|(&u, twiddle)| Complex {
                re: u * twiddle.re,
                im: u * twiddle.im,
            })
            .collect();
        let spectrum = self.fft.transform(rotated);
        let mut subbands = [Complex::ZERO; QMF_SUBBANDS];
        for ((value, bin), twiddle) in subbands.iter_mut().zip(&spectrum).zip(&self.post) {
            *value = twiddle.times(bin.conj());
        }
        subbands
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 确定性的伪随机输入，幅度在 ±0.5 内。
    fn noise(seed: u64, count: usize) -> Vec<f64> {
        let mut state = seed;
        (0..count)
            .map(|_| {
                state = state
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407);
                let high = u32::try_from(state.wrapping_shr(40)).expect("高 24 位");
                f64::from(high) / 16_777_216.0 - 0.5
            })
            .collect()
    }

    /// 逐句执行伪代码 65：移位、倒序送入、加窗、折叠，再按定义求和。
    struct Direct {
        filter: Vec<f64>,
    }

    impl Direct {
        fn slot(&mut self, samples: &[f64]) -> Vec<Complex> {
            self.filter.rotate_right(QMF_SUBBANDS);
            for (sb, state) in self.filter.iter_mut().take(QMF_SUBBANDS).enumerate() {
                let index = QMF_SUBBANDS
                    .checked_sub(1)
                    .and_then(|last| last.checked_sub(sb));
                *state = *index.and_then(|i| samples.get(i)).expect("64 个采样");
            }
            let z: Vec<f64> = self.filter.iter().zip(QWIN).map(|(x, w)| x * w).collect();
            let u: Vec<f64> = (0..FOLDED)
                .map(|n| {
                    (0..5)
                        .map(|k: usize| {
                            let index = k.checked_mul(FOLDED).and_then(|i| i.checked_add(n));
                            *index.and_then(|i| z.get(i)).expect("640 点")
                        })
                        .sum()
                })
                .collect();
            (0..QMF_SUBBANDS)
                .map(|sb| {
                    u.iter()
                        .enumerate()
                        .fold(Complex::ZERO, |total, (n, &value)| {
                            let phase = (sb as f64 + 0.5) * (2.0 * n as f64 - 1.0);
                            let term = Complex::from_angle(PI / 128.0 * phase);
                            total.plus(Complex {
                                re: value * term.re,
                                im: value * term.im,
                            })
                        })
                })
                .collect()
        }
    }

    #[test]
    fn fft_matches_pseudocode_65_across_slots() {
        let input = noise(7, 24 * QMF_SUBBANDS);
        let mut fast = QmfAnalysis::new();
        let mut direct = Direct {
            filter: vec![0.0; WINDOW],
        };
        let (blocks, _) = input.as_chunks::<QMF_SUBBANDS>();
        for samples in blocks {
            let expected = direct.slot(samples);
            for (value, reference) in fast.slot(samples).iter().zip(&expected) {
                assert!(
                    (value.re - reference.re).abs() < 1e-11,
                    "{value:?} {reference:?}"
                );
                assert!(
                    (value.im - reference.im).abs() < 1e-11,
                    "{value:?} {reference:?}"
                );
            }
        }
    }

    /// 子带 sb 以 `375 × (sb + 1/2)` Hz 为中心、宽 375 Hz。位于子带中心的稳态正弦集中在该子带：
    /// 原型窗在相邻子带中心约衰减 34 dB，隔两个子带以上衰减 70 dB 以上。
    #[test]
    fn a_tone_at_a_subband_centre_stays_in_that_subband() {
        for subband in [0, 11, 12, 40, 63] {
            let frequency = 375.0 * (subband as f64 + 0.5);
            let tone: Vec<f64> = (0..40 * QMF_SUBBANDS)
                .map(|n| libm::sin(2.0 * PI * frequency * n as f64 / 48_000.0))
                .collect();
            let mut analysis = QmfAnalysis::new();
            let mut energy = [0.0; QMF_SUBBANDS];
            let (blocks, _) = tone.as_chunks::<QMF_SUBBANDS>();
            for (slot, samples) in blocks.iter().enumerate() {
                let output = analysis.slot(samples);
                // 前 10 个时隙内窗口尚未填满。
                if slot >= 10 {
                    for (total, value) in energy.iter_mut().zip(&output) {
                        *total += value.re * value.re + value.im * value.im;
                    }
                }
            }
            let own = *energy.get(subband).expect("子带");
            for (other, &value) in energy.iter().enumerate() {
                let limit = match other.abs_diff(subband) {
                    0 => continue,
                    1 => 1e-3,
                    _ => 1e-7,
                };
                assert!(value < own * limit, "子带 {subband} 的正弦泄入子带 {other}");
            }
        }
    }
}

/// 编码端试编评分使用的 QMF 合成（TS103190-1:v1.4.1:5.7.4 伪代码 66）。
/// 所有对象共用变换，重叠历史则逐对象独立保存。无外部解码器依赖。
#[derive(Debug)]
pub(crate) struct Synthesis {
    fft: Fft<FOLDED>,
    pre: Vec<Complex>,
    post: Vec<Complex>,
}

/// 一个对象尚未合并的十个时隙。
#[derive(Debug)]
pub(crate) struct SynthesisHistory(Box<[f64; WINDOW]>);

impl SynthesisHistory {
    pub(crate) fn new() -> Self {
        Self(Box::new([0.0; WINDOW]))
    }
}

impl Synthesis {
    pub(crate) fn new() -> Self {
        let angle = |n: f64| Complex::from_angle(-PI * n / FOLDED as f64);
        Self {
            fft: Fft::new(),
            pre: (0..QMF_SUBBANDS).map(|sb| angle(sb as f64 + 0.5)).collect(),
            post: (0..FOLDED).map(|n| angle(n as f64)).collect(),
        }
    }

    pub(crate) fn slot(
        &self,
        history: &mut SynthesisHistory,
        input: &[Complex; QMF_SUBBANDS],
    ) -> [f64; QMF_SUBBANDS] {
        // exp(jπ(sb+1/2)(2n-255)/128) 的常数相位为 -exp(jπ(sb+1/2)/128)。
        // 取共轭后实部不变，补零至 128 个点即可复用正向 FFT。
        let mut spectrum = vec![Complex::ZERO; FOLDED];
        for ((bin, &x), &phase) in spectrum.iter_mut().zip(input).zip(&self.pre) {
            *bin = x.conj().times(phase);
        }
        let mut folded = [0.0; FOLDED];
        for ((y, bin), &phase) in folded
            .iter_mut()
            .zip(self.fft.transform(spectrum))
            .zip(&self.post)
        {
            *y = -bin.times(phase).re / QMF_SUBBANDS as f64;
        }
        let (even, odd) = folded.split_at(QMF_SUBBANDS);
        // 将本时隙对当前及后九个时隙的贡献累加进未来输出。
        for ((row, weights), section) in history
            .0
            .as_chunks_mut::<QMF_SUBBANDS>()
            .0
            .iter_mut()
            .zip(QWIN.as_chunks::<QMF_SUBBANDS>().0)
            .zip([even, odd].into_iter().cycle())
        {
            for ((target, &x), &weight) in row.iter_mut().zip(section).zip(weights) {
                *target += x * weight;
            }
        }
        let samples = *history
            .0
            .first_chunk::<QMF_SUBBANDS>()
            .expect("至少一个时隙");
        history.0.copy_within(QMF_SUBBANDS.., 0);
        history.0.get_mut(HISTORY..).expect("一个新时隙").fill(0.0);
        samples
    }
}

#[cfg(test)]
mod synthesis_tests {
    use super::*;

    #[test]
    fn modulation_and_overlap_match_direct_sum() {
        let synthesis = Synthesis::new();
        let mut history = SynthesisHistory::new();
        let mut reference = vec![[0.0; FOLDED]; 10];
        for t in 0..13 {
            let input = core::array::from_fn(|k| {
                Complex::from_angle((t * QMF_SUBBANDS + k) as f64 * 0.3125)
            });
            reference.rotate_right(1);
            for (n, v) in reference.first_mut().unwrap().iter_mut().enumerate() {
                *v = input
                    .iter()
                    .enumerate()
                    .map(|(sb, z)| {
                        let phase = PI / 128.0 * (sb as f64 + 0.5) * (2.0 * n as f64 - 255.0);
                        z.times(Complex::from_angle(phase)).re / 64.0
                    })
                    .sum();
            }
            for (i, actual) in synthesis.slot(&mut history, &input).iter().enumerate() {
                let expected: f64 = reference
                    .iter()
                    .enumerate()
                    .map(|(m, section)| {
                        section.get(i + 64 * (m % 2)).unwrap() * QWIN.get(64 * m + i).unwrap()
                    })
                    .sum();
                assert!((expected - actual).abs() < 1e-12);
            }
        }
    }

    #[test]
    fn analysis_and_synthesis_delay_is_577_samples() {
        let mut analysis = QmfAnalysis::new();
        let syn = Synthesis::new();
        let mut state = SynthesisHistory::new();
        let mut result = Vec::new();
        for t in 0..20 {
            let input = core::array::from_fn(|i| f64::from(t == 0 && i == 0));
            result.extend(syn.slot(&mut state, &analysis.slot(&input)));
        }
        let (i, x) = result
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.abs().total_cmp(&b.1.abs()))
            .unwrap();
        assert_eq!(i, 577);
        assert!((x - 1.0).abs() < 1e-3);
    }
}
