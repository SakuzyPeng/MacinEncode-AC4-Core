//! 测试信号用的确定性噪声：SplitMix64 伪随机序列、Box–Muller 高斯数和 Paul Kellet 粉噪滤波器。
//!
//! 只用整数环绕运算、`libm` 和 IEEE 基本运算，各平台逐位相同。例程 `mono_signals` 用它写 ADR-0003 的粉噪和
//! 噪声脉冲；库的测试以同一实现重建 ADR-0011 码率探针的粉噪对象。

use core::f64::consts::TAU;

/// 粉噪的均方根值（满幅为 1）和随机种子。
pub const PINK_RMS: f64 = 0.1;
pub const PINK_SEED: u64 = 0x4D31_5049_4E4B;
/// 丢弃的预热采样数，让滤波器最长的时间常数（约 877 个采样）充分衰减。
pub const PINK_WARMUP: usize = 48_000;
/// 96 帧。
pub const PINK_SAMPLES: usize = 196_608;

/// 高斯白噪声经 [`PinkFilter`] 滤波，再缩放到均方根 [`PINK_RMS`]。
pub fn pink_noise(samples: usize) -> Vec<f32> {
    let mut noise = Gaussian::new(PINK_SEED);
    let mut filter = PinkFilter::default();
    for _ in 0..PINK_WARMUP {
        filter.process(noise.next());
    }
    let raw: Vec<f64> = (0..samples).map(|_| filter.process(noise.next())).collect();
    let power = raw.iter().map(|value| value * value).sum::<f64>() / samples as f64;
    let scale = PINK_RMS / libm::sqrt(power);
    raw.iter().map(|value| (value * scale) as f32).collect()
}

/// SplitMix64 伪随机序列，只用整数环绕运算。
#[derive(Debug)]
pub struct SplitMix64(u64);

impl SplitMix64 {
    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ z.wrapping_shr(30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ z.wrapping_shr(27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ z.wrapping_shr(31)
    }

    /// [0, 1) 上的均匀分布，取高 53 位。
    pub fn uniform(&mut self) -> f64 {
        self.next().wrapping_shr(11) as f64 / 9_007_199_254_740_992.0
    }
}

/// Box–Muller 变换得到的标准正态伪随机数，每对均匀数产出两个值。
#[derive(Debug)]
pub struct Gaussian {
    source: SplitMix64,
    spare: Option<f64>,
}

impl Gaussian {
    pub const fn new(seed: u64) -> Self {
        Self {
            source: SplitMix64(seed),
            spare: None,
        }
    }

    pub fn next(&mut self) -> f64 {
        if let Some(value) = self.spare.take() {
            return value;
        }
        // 1 − u 落在 (0, 1]，对数有定义。
        let radius = libm::sqrt(-2.0 * libm::log(1.0 - self.source.uniform()));
        let angle = TAU * self.source.uniform();
        self.spare = Some(radius * libm::sin(angle));
        radius * libm::cos(angle)
    }
}

/// Paul Kellet 的经验粉噪滤波器：六个一阶递归支路之和，加上直通项和延迟一个采样的项。
/// 在 48 kHz 下，20 Hz 至 20 kHz 内幅度响应与 −10 log10 f 的偏差不超过 0.06 dB，见测试。
#[derive(Debug, Default)]
pub struct PinkFilter {
    branches: [f64; 6],
    delayed: f64,
}

pub const PINK_POLES: [f64; 6] = [0.99886, 0.99332, 0.969, 0.8665, 0.55, -0.7616];
pub const PINK_GAINS: [f64; 6] = [
    0.055_517_9,
    0.075_075_9,
    0.153_852,
    0.310_485_6,
    0.532_952_2,
    -0.016_898,
];
pub const PINK_DIRECT: f64 = 0.5362;
pub const PINK_DELAYED: f64 = 0.115_926;

impl PinkFilter {
    pub fn process(&mut self, white: f64) -> f64 {
        let mut sum = 0.0;
        for ((branch, pole), gain) in self.branches.iter_mut().zip(PINK_POLES).zip(PINK_GAINS) {
            *branch = pole * *branch + white * gain;
            sum += *branch;
        }
        let out = sum + self.delayed + white * PINK_DIRECT;
        self.delayed = white * PINK_DELAYED;
        out
    }
}
