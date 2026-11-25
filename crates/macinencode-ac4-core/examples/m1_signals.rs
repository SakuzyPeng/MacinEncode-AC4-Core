//! 写出 ADR-0003 第 12 条音频层的测试信号，均为 48 kHz 单声道 32 位浮点 WAV。
//!
//! ```bash
//! cargo run --locked --release --example m1_signals -- OUT_DIR
//! ```
//!
//! 信号在 f64 中生成，只用 `libm` 和 IEEE 基本运算，最后舍入到 f32，因此各平台写出的文件逐字节相同。
//! 已存在的文件不会被覆盖。各信号的定义见 ADR-0003 的"M1 音频验收方法"。

use core::f64::consts::TAU;
use std::path::PathBuf;
use std::process::ExitCode;

#[path = "support/outputs.rs"]
mod outputs;
#[cfg(test)]
#[path = "support/wav.rs"]
mod wav;

const USAGE: &str = "usage: m1_signals OUT_DIR";

const SAMPLE_RATE: f64 = 48_000.0;

/// 正弦的频率（Hz）和峰值相对满幅的衰减（dB）。
const SINES: [(u16, u8); 7] = [
    (100, 6),
    (997, 6),
    (5000, 6),
    (15_000, 6),
    (997, 20),
    (997, 40),
    (997, 60),
];
/// 48 帧。
const SINE_SAMPLES: usize = 98_304;

/// 指数扫频的起止频率（Hz）和峰值衰减（dB）。
const SWEEP: (f64, f64, f64) = (20.0, 20_000.0, 6.0);
/// 192 帧。
const SWEEP_SAMPLES: usize = 393_216;

/// 粉噪的均方根值（满幅为 1）和随机种子。
const PINK_RMS: f64 = 0.1;
const PINK_SEED: u64 = 0x4D31_5049_4E4B;
/// 丢弃的预热采样数，让滤波器最长的时间常数（约 877 个采样）充分衰减。
const PINK_WARMUP: usize = 48_000;
/// 96 帧。
const PINK_SAMPLES: usize = 196_608;

/// 噪声脉冲：每段开头一个指数衰减的高斯噪声脉冲。
const BURSTS: usize = 16;
/// 6 帧加 384 个采样，使 16 个脉冲起点落在帧内 16 个不同位置（128 的倍数）。
const BURST_SPACING: usize = 12_672;
const BURST_LENGTH: usize = 4800;
/// 衰减时间常数，480 个采样即 10 ms。
const BURST_DECAY: f64 = 480.0;
const BURST_SIGMA: f64 = 0.1;
const BURST_SEED: u64 = 0x004D_3142_5552_5354;
/// 96 帧。
const BURST_SAMPLES: usize = 196_608;

/// 12 帧。
const SILENCE_SAMPLES: usize = 24_576;

/// 一个测试信号及其文件名。
#[derive(Debug)]
struct Signal {
    name: String,
    samples: Vec<f32>,
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("{message}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), String> {
    let mut args = std::env::args_os().skip(1);
    let out_dir = PathBuf::from(args.next().ok_or(USAGE)?);
    if args.next().is_some() {
        return Err(USAGE.to_owned());
    }
    let signals = signals();
    let files = signals
        .iter()
        .map(|signal| Ok((out_dir.join(&signal.name), wav_bytes(&signal.samples)?)))
        .collect::<Result<Vec<_>, String>>()?;
    let borrowed: Vec<(PathBuf, &[u8])> = files
        .iter()
        .map(|(path, bytes)| (path.clone(), bytes.as_slice()))
        .collect();
    outputs::write_new_files(&borrowed)?;
    for (signal, (path, _)) in signals.iter().zip(&files) {
        println!("{}: {} samples", path.display(), signal.samples.len());
    }
    Ok(())
}

/// 全部测试信号，按写出顺序排列。
fn signals() -> Vec<Signal> {
    let mut list: Vec<Signal> = SINES
        .iter()
        .map(|&(frequency, attenuation)| Signal {
            name: format!("sine_{frequency}hz_m{attenuation:02}dbfs.wav"),
            samples: sine(
                f64::from(frequency),
                amplitude(f64::from(attenuation)),
                SINE_SAMPLES,
            ),
        })
        .collect();
    let (start, end, attenuation) = SWEEP;
    list.push(Signal {
        name: format!("sweep_{start}hz_{end}hz_m{attenuation:02}dbfs.wav"),
        samples: sweep(start, end, amplitude(attenuation), SWEEP_SAMPLES),
    });
    list.push(Signal {
        name: "pink_noise_rms_m20db.wav".to_owned(),
        samples: pink_noise(PINK_SAMPLES),
    });
    list.push(Signal {
        name: "noise_bursts.wav".to_owned(),
        samples: noise_bursts(BURST_SAMPLES),
    });
    list.push(Signal {
        name: "silence.wav".to_owned(),
        samples: vec![0.0; SILENCE_SAMPLES],
    });
    list
}

/// 峰值比满幅低 `attenuation` dB 时的线性幅度。
fn amplitude(attenuation: f64) -> f64 {
    libm::pow(10.0, -attenuation / 20.0)
}

/// `amplitude × sin(2π × frequency × t / 48000)`。先取周期数的小数部分，避免大相位损失精度。
fn sine(frequency: f64, amplitude: f64, samples: usize) -> Vec<f32> {
    (0..samples)
        .map(|t| {
            let cycles = frequency * t as f64 / SAMPLE_RATE;
            (amplitude * libm::sin(TAU * (cycles - libm::floor(cycles)))) as f32
        })
        .collect()
}

/// 指数扫频：瞬时频率从 `start` 按指数升到 `end`，在最后一个采样之后达到 `end`。
fn sweep(start: f64, end: f64, amplitude: f64, samples: usize) -> Vec<f32> {
    // 频率每经过 `rate` 秒增大 e 倍。
    let rate = samples as f64 / SAMPLE_RATE / libm::log(end / start);
    (0..samples)
        .map(|t| {
            let cycles = start * rate * libm::expm1(t as f64 / SAMPLE_RATE / rate);
            (amplitude * libm::sin(TAU * (cycles - libm::floor(cycles)))) as f32
        })
        .collect()
}

/// 高斯白噪声经 [`PinkFilter`] 滤波，再缩放到均方根 [`PINK_RMS`]。
fn pink_noise(samples: usize) -> Vec<f32> {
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

/// 每隔 [`BURST_SPACING`] 个采样起一个脉冲：标准差 [`BURST_SIGMA`] 的高斯噪声乘以 `exp(−n / 480)`，
/// 持续 [`BURST_LENGTH`] 个采样，其余为零。
fn noise_bursts(samples: usize) -> Vec<f32> {
    let mut noise = Gaussian::new(BURST_SEED);
    let mut out = vec![0.0_f32; samples];
    for burst in out.chunks_mut(BURST_SPACING).take(BURSTS) {
        for (n, sample) in burst.iter_mut().take(BURST_LENGTH).enumerate() {
            let envelope = libm::exp(-(n as f64) / BURST_DECAY);
            *sample = (BURST_SIGMA * noise.next() * envelope) as f32;
        }
    }
    out
}

/// SplitMix64 伪随机序列，只用整数环绕运算。
#[derive(Debug)]
struct SplitMix64(u64);

impl SplitMix64 {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ z.wrapping_shr(30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ z.wrapping_shr(27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ z.wrapping_shr(31)
    }

    /// [0, 1) 上的均匀分布，取高 53 位。
    fn uniform(&mut self) -> f64 {
        self.next().wrapping_shr(11) as f64 / 9_007_199_254_740_992.0
    }
}

/// Box–Muller 变换得到的标准正态伪随机数，每对均匀数产出两个值。
#[derive(Debug)]
struct Gaussian {
    source: SplitMix64,
    spare: Option<f64>,
}

impl Gaussian {
    const fn new(seed: u64) -> Self {
        Self {
            source: SplitMix64(seed),
            spare: None,
        }
    }

    fn next(&mut self) -> f64 {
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
struct PinkFilter {
    branches: [f64; 6],
    delayed: f64,
}

const PINK_POLES: [f64; 6] = [0.99886, 0.99332, 0.969, 0.8665, 0.55, -0.7616];
const PINK_GAINS: [f64; 6] = [
    0.055_517_9,
    0.075_075_9,
    0.153_852,
    0.310_485_6,
    0.532_952_2,
    -0.016_898,
];
const PINK_DIRECT: f64 = 0.5362;
const PINK_DELAYED: f64 = 0.115_926;

impl PinkFilter {
    fn process(&mut self, white: f64) -> f64 {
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

/// 单声道 48 kHz 的 32 位浮点 WAV：18 字节的 `fmt `（`cbSize = 0`）、`fact` 和 `data`。
fn wav_bytes(samples: &[f32]) -> Result<Vec<u8>, String> {
    let too_long = || format!("{} samples do not fit in a WAV file", samples.len());
    let frames = u32::try_from(samples.len()).map_err(|_| too_long())?;
    let data_bytes = frames.checked_mul(4).ok_or_else(too_long)?;
    // "WAVE"、`fmt ` 块（8 + 18）、`fact` 块（8 + 4）和 `data` 块头（8）共 50 字节。
    let riff_size = data_bytes.checked_add(50).ok_or_else(too_long)?;
    let mut out =
        Vec::with_capacity(usize::try_from(riff_size).map_or(0, |size| size.saturating_add(8)));
    out.extend(b"RIFF");
    out.extend(riff_size.to_le_bytes());
    out.extend(b"WAVE");
    out.extend(b"fmt ");
    out.extend(18_u32.to_le_bytes());
    out.extend(3_u16.to_le_bytes()); // WAVE_FORMAT_IEEE_FLOAT
    out.extend(1_u16.to_le_bytes());
    out.extend(48_000_u32.to_le_bytes());
    out.extend(192_000_u32.to_le_bytes());
    out.extend(4_u16.to_le_bytes());
    out.extend(32_u16.to_le_bytes());
    out.extend(0_u16.to_le_bytes());
    out.extend(b"fact");
    out.extend(4_u32.to_le_bytes());
    out.extend(frames.to_le_bytes());
    out.extend(b"data");
    out.extend(data_bytes.to_le_bytes());
    for sample in samples {
        out.extend(sample.to_le_bytes());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};
    use std::io::{Cursor, Read};

    fn rms(samples: &[f32]) -> f64 {
        let power = samples
            .iter()
            .map(|&sample| f64::from(sample) * f64::from(sample))
            .sum::<f64>();
        libm::sqrt(power / samples.len() as f64)
    }

    fn peak(samples: &[f32]) -> f64 {
        samples
            .iter()
            .map(|&sample| f64::from(sample.abs()))
            .fold(0.0, f64::max)
    }

    #[test]
    fn writes_float_wavs_that_read_back_exactly() {
        let samples = [0.0, 0.5, -1.0, f32::MIN_POSITIVE, 0.123_456_79];
        let bytes = wav_bytes(&samples).expect("WAV");
        let mut cursor = Cursor::new(bytes.as_slice());
        let header = wav::read_header(&mut cursor, Some(bytes.len() as u64)).expect("WAV 头");
        assert_eq!(header.encoding, wav::Encoding::Float32);
        assert_eq!(
            (header.channels, header.sample_rate, header.channel_mask),
            (1, 48_000, None)
        );
        assert_eq!(header.data_bytes, 20);
        let mut data = Vec::new();
        cursor.read_to_end(&mut data).expect("data 块");
        assert_eq!(
            header.encoding.decode(&data, |sample| sample as f32),
            samples
        );
    }

    #[test]
    fn signals_cover_whole_frames_at_their_nominal_levels() {
        let signals = signals();
        assert_eq!(signals.len(), 11);
        for signal in &signals {
            assert!(signal.samples.len().is_multiple_of(2048), "{}", signal.name);
            assert!(peak(&signal.samples) < 1.0, "{}", signal.name);
        }
        let names: Vec<&str> = signals.iter().map(|signal| signal.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "sine_100hz_m06dbfs.wav",
                "sine_997hz_m06dbfs.wav",
                "sine_5000hz_m06dbfs.wav",
                "sine_15000hz_m06dbfs.wav",
                "sine_997hz_m20dbfs.wav",
                "sine_997hz_m40dbfs.wav",
                "sine_997hz_m60dbfs.wav",
                "sweep_20hz_20000hz_m06dbfs.wav",
                "pink_noise_rms_m20db.wav",
                "noise_bursts.wav",
                "silence.wav",
            ]
        );
        // 正弦和扫频的均方根约为幅度的 1/√2，峰值不超过幅度。信号不含整数个周期，
        // 100 Hz 正弦的均方根因此偏离约 1e-4。
        for (signal, &(_, attenuation)) in signals.iter().zip(&SINES) {
            let expected = amplitude(f64::from(attenuation));
            assert!(
                (rms(&signal.samples) * core::f64::consts::SQRT_2 / expected - 1.0).abs() < 1e-3,
                "{}",
                signal.name
            );
            assert!(peak(&signal.samples) <= expected * (1.0 + 1e-7));
        }
        let sweep = signals.get(7).expect("扫频");
        let expected = amplitude(SWEEP.2);
        assert!((rms(&sweep.samples) * core::f64::consts::SQRT_2 / expected - 1.0).abs() < 1e-3);
        assert!(peak(&sweep.samples) <= expected * (1.0 + 1e-7));
        let pink = signals.get(8).expect("粉噪");
        assert!((rms(&pink.samples) / PINK_RMS - 1.0).abs() < 1e-6);
        let silence = signals.get(10).expect("静音");
        assert!(silence.samples.iter().all(|&sample| sample == 0.0));
    }

    #[test]
    fn bursts_start_at_sixteen_frame_phases_and_end_in_silence() {
        let bursts = noise_bursts(BURST_SAMPLES);
        let mut phases = Vec::new();
        for (index, segment) in bursts.chunks(BURST_SPACING).enumerate() {
            let (burst, rest) = segment.split_at(BURST_LENGTH);
            assert!(burst.first().is_some_and(|&sample| sample != 0.0));
            assert!(rest.iter().all(|&sample| sample == 0.0));
            // 包络在脉冲末尾降到 exp(−10)。
            let (head, tail) = burst.split_at(burst.len().saturating_sub(480));
            assert!(peak(tail) < peak(head) * 1e-3);
            phases.push(index.checked_mul(BURST_SPACING).expect("不溢出") % 2048);
        }
        phases.sort_unstable();
        let expected: Vec<usize> = (0..2048).step_by(128).collect();
        assert_eq!(phases, expected);
    }

    /// 由各支路的极点和增益直接算出滤波器的频率响应，与理想粉噪 −10 log10 f 比较，以 1 kHz 归一化。
    #[test]
    fn pink_filter_follows_minus_3_db_per_octave() {
        let response = |frequency: f64| {
            let omega = TAU * frequency / SAMPLE_RATE;
            let (cos, sin) = (libm::cos(omega), libm::sin(omega));
            // 1 / (1 − a·e^(−jω)) 的分母为 (1 − a·cos ω) + j·a·sin ω。
            let (mut re, mut im) = (PINK_DIRECT + PINK_DELAYED * cos, -PINK_DELAYED * sin);
            for (pole, gain) in PINK_POLES.iter().zip(PINK_GAINS) {
                let (denominator_re, denominator_im) = (1.0 - pole * cos, pole * sin);
                let norm = denominator_re * denominator_re + denominator_im * denominator_im;
                re += gain * denominator_re / norm;
                im -= gain * denominator_im / norm;
            }
            10.0 * libm::log10(re * re + im * im)
        };
        let reference = response(1000.0);
        // 从 20 Hz 到 20 kHz 取 241 个对数等距的频率，间隔约 1/24 倍频程。最大偏差约 0.053 dB，在 112 Hz 附近。
        for step in 0..=240_u8 {
            let frequency = 20.0 * libm::pow(1000.0, f64::from(step) / 240.0);
            let deviation =
                response(frequency) - reference + 10.0 * libm::log10(frequency / 1000.0);
            assert!(deviation.abs() < 0.06, "{frequency} Hz: {deviation} dB");
        }
    }

    /// 固定各文件的 SHA-256。信号只用 libm 和 IEEE 基本运算生成，各平台应得到相同的值。
    #[test]
    fn generated_files_are_reproducible() {
        let expected = [
            (
                "sine_100hz_m06dbfs.wav",
                "231d8c602d0bdccb009c5ce92ade34296f4983e4030bba056803c35dc59d7842",
            ),
            (
                "sine_997hz_m06dbfs.wav",
                "ecd6af98881ce314f06584a68f40250b86acbc8de6099b076f4c871dae4d3527",
            ),
            (
                "sine_5000hz_m06dbfs.wav",
                "7be0a227324d6f114ebdee518542c98b6b965c20842516bdfa32c3dc4240d3f3",
            ),
            (
                "sine_15000hz_m06dbfs.wav",
                "0f0332bfc8a360fa7a945a41e1bf7fc9cdcfeab6b3c0ac4fff76e9d18272ef42",
            ),
            (
                "sine_997hz_m20dbfs.wav",
                "f7f7124d9659fc94d3674b0aaf0e2a591e18eac1b6158c01525fe26d301bd18a",
            ),
            (
                "sine_997hz_m40dbfs.wav",
                "eb29e3d9e2694ac7c1343fe1e7f0fea6334cac0b696bf3b148bc3b5091f4633c",
            ),
            (
                "sine_997hz_m60dbfs.wav",
                "259df734bce885216b9b3a9682cf98a9458cd5e21af24cc8e9a1f8b9268caa1d",
            ),
            (
                "sweep_20hz_20000hz_m06dbfs.wav",
                "987f9cfb5465ce3c36f460e7eca5de640b82a6964fd9bc8feae2c78498add848",
            ),
            (
                "pink_noise_rms_m20db.wav",
                "96a462b2b018428d3d591625edd8eed706cd6bd74cb6df64d295c5d446afcd6b",
            ),
            (
                "noise_bursts.wav",
                "dc010f3e0289c7477a5ad5aabd16285c4bd1742f6d80d4462f9772c6feeeb1fe",
            ),
            (
                "silence.wav",
                "db7e01025dec9ed8ec683d44e3fd55f0bbeb4eb85651fda87dfafd1aaec517d4",
            ),
        ];
        let signals = signals();
        assert_eq!(signals.len(), expected.len());
        for (signal, (name, digest)) in signals.iter().zip(expected) {
            let bytes = wav_bytes(&signal.samples).expect("WAV");
            assert_eq!(signal.name, name);
            assert_eq!(format!("{:x}", Sha256::digest(bytes)), digest, "{name}");
        }
    }
}
