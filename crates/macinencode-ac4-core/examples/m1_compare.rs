//! 按预定采样坐标比较参考解码器的输出与编码输入（ADR-0003 第 12 条音频层）。
//!
//! ```bash
//! cargo run --locked --release --example m1_compare -- INPUT.wav DECODED.wav OFFSET CHANNEL [GAIN]
//! ```
//!
//! `INPUT.wav` 须为 48 kHz 单声道，`DECODED.wav` 须为 48 kHz，声道数不限。参考信号 `r[t]` 是输入采样 `t`
//! 乘以 `GAIN`（缺省为 1），与解码输出第 `CHANNEL` 个声道（从 0 起算）的采样 `OFFSET + t` 比较，不做互相关搜索。
//! 未裁剪的同步帧解码取 `OFFSET = D`，按 `elst` 呈现的 MP4 取 0。
//!
//! 第 k 帧是输入采样 `[2048k, 2048k + 2048)`。例程逐帧打印参考与误差的均方电平、SNR 和 1/3 倍频程频带能量误差的
//! 范围，再打印汇总。输入为数字静音时，检查输出窗口内的采样是否全为 0。指标定义见 ADR-0003 的"M1 音频验收方法"。

use core::f64::consts::TAU;
use std::fs::File;
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

#[path = "support/wav.rs"]
mod wav;

const USAGE: &str = "usage: m1_compare INPUT.wav DECODED.wav OFFSET CHANNEL [GAIN]";

const SAMPLE_RATE: u32 = 48_000;
/// 分析帧长，等于 M1 的帧长。
const FRAME: usize = 2048;
/// FFT 频点间隔，48000 / 2048 Hz。
const BIN_HZ: f64 = 23.4375;
/// 频带的参考能量低于该帧带内参考总能量这么多 dB 时，不统计这个频带的误差。
const BAND_FLOOR_DB: f64 = -30.0;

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
    let input_path = PathBuf::from(args.next().ok_or(USAGE)?);
    let decoded_path = PathBuf::from(args.next().ok_or(USAGE)?);
    let offset = args
        .next()
        .ok_or(USAGE)?
        .to_str()
        .and_then(|text| text.parse::<u64>().ok())
        .ok_or("OFFSET must be a non-negative integer")?;
    let channel = args
        .next()
        .ok_or(USAGE)?
        .to_str()
        .and_then(|text| text.parse::<u16>().ok())
        .ok_or("CHANNEL must be a channel index starting from 0")?;
    let gain = match args.next() {
        Some(text) => text
            .to_str()
            .and_then(|text| text.parse::<f64>().ok())
            .filter(|gain| gain.is_finite() && *gain > 0.0)
            .ok_or("GAIN must be a positive number")?,
        None => 1.0,
    };
    if args.next().is_some() {
        return Err(USAGE.to_owned());
    }

    let (input, input_samples) = read_wav(&input_path)?;
    if input.channels != 1 || input.sample_rate != SAMPLE_RATE {
        return Err(format!(
            "{}: expected 48000 Hz mono, found {} Hz with {} channels",
            input_path.display(),
            input.sample_rate,
            input.channels
        ));
    }
    if input_samples.is_empty() {
        return Err(format!("{}: no samples to compare", input_path.display()));
    }
    let (decoded, decoded_samples) = read_wav(&decoded_path)?;
    if decoded.sample_rate != SAMPLE_RATE {
        return Err(format!(
            "{}: expected 48000 Hz, found {} Hz",
            decoded_path.display(),
            decoded.sample_rate
        ));
    }
    let window = Window {
        channels: decoded.channels,
        channel,
        offset,
        length: input_samples.len(),
    };
    let (output, others_peak) = window.extract(&decoded_samples)?;
    let reference: Vec<f64> = input_samples
        .iter()
        .map(|&sample| gain * f64::from(sample))
        .collect();
    let analysis = Analysis::new();
    let frames = analysis.compare(&reference, &output);
    let summary = Summary::new(&frames, &reference, &output);

    println!(
        "input: {}: {} samples",
        input_path.display(),
        input_samples.len()
    );
    let mask = decoded.channel_mask.map_or_else(
        || "no channel mask".to_owned(),
        |mask| format!("mask {mask:#010x}"),
    );
    println!(
        "decoded: {}: {} channels ({mask}), {} samples per channel",
        decoded_path.display(),
        decoded.channels,
        decoded_samples
            .len()
            .checked_div(usize::from(decoded.channels))
            .unwrap_or(0)
    );
    println!(
        "window: channel {channel}, decoded samples [{offset}, {offset} + {}), gain {gain}",
        input_samples.len()
    );
    println!("frame    ref_db    err_db    snr_db  band_min  band_max");
    for (index, frame) in frames.iter().enumerate() {
        let (low, high) = frame
            .band_range()
            .map_or((None, None), |(low, high)| (Some(low), Some(high)));
        println!(
            "{index:>5} {:>9} {:>9} {:>9} {:>9} {:>9}",
            show(Some(frame.reference_db)),
            show(Some(frame.error_db)),
            show(frame.snr_db),
            show(low),
            show(high)
        );
    }
    print!("{}", summary.render(&analysis.bands, others_peak));
    Ok(())
}

/// 读入整个 WAV，返回头信息和交织的归一化采样。
fn read_wav(path: &Path) -> Result<(wav::Wav, Vec<f32>), String> {
    let context = |message: String| format!("{}: {message}", path.display());
    let file = File::open(path).map_err(|e| context(e.to_string()))?;
    let metadata = file.metadata().map_err(|e| context(e.to_string()))?;
    let file_bytes = metadata.is_file().then_some(metadata.len());
    let mut reader = BufReader::new(file);
    let header = wav::read_header(&mut reader, file_bytes).map_err(context)?;
    let length = usize::try_from(header.data_bytes)
        .map_err(|_| context("data chunk does not fit in memory".to_owned()))?;
    let mut data = Vec::new();
    data.try_reserve_exact(length)
        .map_err(|e| context(format!("data chunk: {e}")))?;
    reader
        .take(header.data_bytes)
        .read_to_end(&mut data)
        .map_err(|e| context(format!("data chunk: {e}")))?;
    if data.len() != length {
        return Err(context("file ends inside the data chunk".to_owned()));
    }
    let samples = header.encoding.decode(&data);
    Ok((header, samples))
}

/// 解码输出中参与比较的区间。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Window {
    channels: u16,
    channel: u16,
    offset: u64,
    length: usize,
}

impl Window {
    /// 从交织采样中取出第 `channel` 个声道的 `[offset, offset + length)`，并返回其余声道在同一区间的峰值。
    fn extract(&self, samples: &[f32]) -> Result<(Vec<f64>, f64), String> {
        if self.channel >= self.channels {
            return Err(format!(
                "CHANNEL {} is out of range for {} channels",
                self.channel, self.channels
            ));
        }
        let width = usize::from(self.channels);
        let available = samples.len().checked_div(width).unwrap_or(0);
        let end = usize::try_from(self.offset)
            .ok()
            .and_then(|start| start.checked_add(self.length));
        let Some(start) = end
            .filter(|&end| end <= available)
            .and_then(|end| end.checked_sub(self.length))
        else {
            return Err(format!(
                "the window [{}, {} + {}) exceeds the {available} decoded samples per channel",
                self.offset, self.offset, self.length
            ));
        };
        let mut output = Vec::with_capacity(self.length);
        let mut others = 0.0_f64;
        for frame in samples.chunks_exact(width).skip(start).take(self.length) {
            for (index, &sample) in frame.iter().enumerate() {
                if index == usize::from(self.channel) {
                    output.push(f64::from(sample));
                } else {
                    others = others.max(f64::from(sample).abs());
                }
            }
        }
        Ok((output, others))
    }
}

/// 1/3 倍频程频带：IEC 61260-1 十进制体系的中心频率 1000 × 10^(x/10) Hz，x = −17…13，
/// 下、上边界为 1000 × 10^((2x ∓ 1)/20) Hz。相邻频带共用同一个边界值。
#[derive(Debug, Clone, Copy, PartialEq)]
struct Band {
    center: f64,
    lower: f64,
    upper: f64,
}

fn third_octave_bands() -> Vec<Band> {
    let frequency = |exponent: f64| 1000.0 * libm::pow(10.0, exponent);
    (-17_i32..=13)
        .map(|x| {
            let x = f64::from(x);
            Band {
                center: frequency(x / 10.0),
                lower: frequency((2.0 * x - 1.0) / 20.0),
                upper: frequency((2.0 * x + 1.0) / 20.0),
            }
        })
        .collect()
}

/// 逐帧分析所需的窗、频带和频点归属。
#[derive(Debug)]
struct Analysis {
    /// 2048 点周期 Hann 窗。
    window: Vec<f64>,
    bands: Vec<Band>,
    /// FFT 频点 0…1024 所属的频带。频点频率 f 满足下边界 ≤ f < 上边界时属于该频带。
    bins: Vec<Option<usize>>,
}

/// 一帧的比较结果。
#[derive(Debug, Clone, PartialEq)]
struct FrameReport {
    /// 参考信号的均方电平，单位 dB，满幅为 1。
    reference_db: f64,
    /// 误差 `y − r` 的均方电平。
    error_db: f64,
    /// 参考帧为数字静音时没有 SNR。
    snr_db: Option<f64>,
    /// 达到统计门限的频带序号及其能量误差 `10 log10(E_y / E_r)`。
    band_errors: Vec<(usize, f64)>,
}

impl FrameReport {
    fn band_range(&self) -> Option<(f64, f64)> {
        self.band_errors.iter().fold(None, |range, &(_, error)| {
            Some(range.map_or((error, error), |(low, high): (f64, f64)| {
                (low.min(error), high.max(error))
            }))
        })
    }
}

impl Analysis {
    fn new() -> Self {
        let window = (0..FRAME)
            .map(|n| 0.5 - 0.5 * libm::cos(TAU * n as f64 / FRAME as f64))
            .collect();
        let bands = third_octave_bands();
        let bins = (0..=FRAME / 2)
            .map(|bin| {
                let frequency = bin as f64 * BIN_HZ;
                bands
                    .iter()
                    .position(|band| band.lower <= frequency && frequency < band.upper)
            })
            .collect();
        Self {
            window,
            bands,
            bins,
        }
    }

    /// 按 2048 个采样分帧比较。`reference` 与 `output` 等长；最后一帧不足 2048 个采样时，频谱分析补零。
    fn compare(&self, reference: &[f64], output: &[f64]) -> Vec<FrameReport> {
        reference
            .chunks(FRAME)
            .zip(output.chunks(FRAME))
            .map(|(reference, output)| {
                let samples = reference.len() as f64;
                let reference_power: f64 = reference.iter().map(|x| x * x).sum();
                let error_power: f64 = reference
                    .iter()
                    .zip(output)
                    .map(|(x, y)| (y - x) * (y - x))
                    .sum();
                let energies = self.band_energies(reference, output);
                let total: f64 = energies.iter().map(|&(energy, _)| energy).sum();
                let floor = total * libm::pow(10.0, BAND_FLOOR_DB / 10.0);
                let band_errors = energies
                    .iter()
                    .enumerate()
                    .filter(|&(_, &(energy, _))| energy > 0.0 && energy >= floor)
                    .map(|(band, &(energy, decoded))| (band, power_db(decoded / energy)))
                    .collect();
                FrameReport {
                    reference_db: power_db(reference_power / samples),
                    error_db: power_db(error_power / samples),
                    snr_db: (reference_power > 0.0)
                        .then(|| power_db(reference_power / error_power)),
                    band_errors,
                }
            })
            .collect()
    }

    /// 两路信号加窗后的各频带能量，依次为参考和输出。
    fn band_energies(&self, reference: &[f64], output: &[f64]) -> Vec<(f64, f64)> {
        let spectrum = |signal: &[f64]| {
            let windowed: Vec<Complex> = self
                .window
                .iter()
                .zip(signal.iter().chain(core::iter::repeat(&0.0)))
                .map(|(w, x)| Complex { re: w * x, im: 0.0 })
                .collect();
            fft(&windowed)
        };
        let (reference, output) = (spectrum(reference), spectrum(output));
        let mut energies = vec![(0.0, 0.0); self.bands.len()];
        for ((band, r), y) in self.bins.iter().zip(&reference).zip(&output) {
            if let Some(slot) = band.and_then(|band| energies.get_mut(band)) {
                slot.0 += r.norm_sqr();
                slot.1 += y.norm_sqr();
            }
        }
        energies
    }
}

/// 功率比的分贝数。
fn power_db(ratio: f64) -> f64 {
    10.0 * libm::log10(ratio)
}

fn show(value: Option<f64>) -> String {
    value.map_or_else(|| "-".to_owned(), |value| format!("{value:.2}"))
}

/// 某一帧的取值。
#[derive(Debug, Clone, Copy, PartialEq)]
struct AtFrame {
    frame: usize,
    value: f64,
}

/// 逐帧 SNR 的统计，只计有信号的帧。帧数为偶数时，中位数取较小的中间值。
#[derive(Debug, Clone, Copy, PartialEq)]
struct SnrStats {
    min: AtFrame,
    median: f64,
    max: AtFrame,
}

/// 某一帧某一频带的能量误差。
#[derive(Debug, Clone, Copy, PartialEq)]
struct BandError {
    frame: usize,
    band: usize,
    value: f64,
}

/// 全部帧的汇总。
#[derive(Debug, Clone, PartialEq)]
struct Summary {
    /// 整个区间的 SNR，参考全为零时没有。
    overall_snr_db: Option<f64>,
    frame_snr: Option<SnrStats>,
    /// 所有统计频带中能量误差的最小值和最大值。
    band_error: Option<(BandError, BandError)>,
    reference_peak: f64,
    /// 输出峰值的位置（相对窗口起点）和绝对值。
    output_peak: (usize, f64),
    /// 参考全为零时，输出窗口中非零采样的个数。
    silence_violations: Option<usize>,
}

impl Summary {
    fn new(frames: &[FrameReport], reference: &[f64], output: &[f64]) -> Self {
        let reference_power: f64 = reference.iter().map(|x| x * x).sum();
        let error_power: f64 = reference
            .iter()
            .zip(output)
            .map(|(x, y)| (y - x) * (y - x))
            .sum();
        let mut snrs: Vec<AtFrame> = frames
            .iter()
            .enumerate()
            .filter_map(|(frame, report)| report.snr_db.map(|value| AtFrame { frame, value }))
            .collect();
        snrs.sort_by(|a, b| a.value.total_cmp(&b.value));
        let frame_snr = snrs.first().zip(snrs.last()).and_then(|(&min, &max)| {
            snrs.get(snrs.len().saturating_sub(1) / 2)
                .map(|median| SnrStats {
                    min,
                    median: median.value,
                    max,
                })
        });
        let mut band_error: Option<(BandError, BandError)> = None;
        for (frame, report) in frames.iter().enumerate() {
            for &(band, value) in &report.band_errors {
                let entry = BandError { frame, band, value };
                band_error = Some(band_error.map_or((entry, entry), |(low, high)| {
                    (
                        if value < low.value { entry } else { low },
                        if value > high.value { entry } else { high },
                    )
                }));
            }
        }
        let output_peak = output
            .iter()
            .enumerate()
            .fold((0, 0.0), |peak, (index, &sample)| {
                if sample.abs() > peak.1 {
                    (index, sample.abs())
                } else {
                    peak
                }
            });
        Self {
            overall_snr_db: (reference_power > 0.0)
                .then(|| power_db(reference_power / error_power)),
            frame_snr,
            band_error,
            reference_peak: reference.iter().map(|x| x.abs()).fold(0.0, f64::max),
            output_peak,
            silence_violations: (reference_power == 0.0)
                .then(|| output.iter().filter(|&&sample| sample != 0.0).count()),
        }
    }

    fn render(&self, bands: &[Band], others_peak: f64) -> String {
        let band_name = |band: usize| {
            bands.get(band).map_or_else(
                || format!("band {band}"),
                |band| format!("{:.0} Hz band", band.center),
            )
        };
        let mut text = String::new();
        let mut line = |line: String| {
            text.push_str(&line);
            text.push('\n');
        };
        line(self.overall_snr_db.map_or_else(
            || "overall SNR: none, the reference is digital silence".to_owned(),
            |snr| format!("overall SNR: {} dB", show(Some(snr))),
        ));
        if let Some(SnrStats { min, median, max }) = self.frame_snr {
            line(format!(
                "frame SNR: min {} dB (frame {}), median {} dB, max {} dB (frame {})",
                show(Some(min.value)),
                min.frame,
                show(Some(median)),
                show(Some(max.value)),
                max.frame
            ));
        }
        if let Some((low, high)) = self.band_error {
            line(format!(
                "band energy error: min {} dB (frame {}, {}), max {} dB (frame {}, {})",
                show(Some(low.value)),
                low.frame,
                band_name(low.band),
                show(Some(high.value)),
                high.frame,
                band_name(high.band)
            ));
        }
        line(format!(
            "peak: reference {:.6}, decoded {:.6} at window sample {}, other channels {others_peak:.6}",
            self.reference_peak, self.output_peak.1, self.output_peak.0
        ));
        if let Some(violations) = self.silence_violations {
            line(if violations == 0 {
                "digital silence: every decoded sample in the window is 0".to_owned()
            } else {
                format!("digital silence: {violations} decoded samples in the window are not 0")
            });
        }
        text
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Complex {
    re: f64,
    im: f64,
}

impl Complex {
    fn norm_sqr(self) -> f64 {
        self.re * self.re + self.im * self.im
    }
}

/// 基 2 递归 FFT，`X[k] = Σ x[n]·e^(−2πikn/N)`。输入长度须为 2 的幂。
fn fft(input: &[Complex]) -> Vec<Complex> {
    if input.len() <= 1 {
        return input.to_vec();
    }
    let even: Vec<Complex> = input.iter().step_by(2).copied().collect();
    let odd: Vec<Complex> = input.iter().skip(1).step_by(2).copied().collect();
    let (even, odd) = (fft(&even), fft(&odd));
    let size = input.len() as f64;
    let mut low = Vec::with_capacity(input.len());
    let mut high = Vec::with_capacity(odd.len());
    for (k, (e, o)) in even.iter().zip(&odd).enumerate() {
        let angle = -TAU * k as f64 / size;
        let (cos, sin) = (libm::cos(angle), libm::sin(angle));
        let twisted = Complex {
            re: o.re * cos - o.im * sin,
            im: o.re * sin + o.im * cos,
        };
        low.push(Complex {
            re: e.re + twisted.re,
            im: e.im + twisted.im,
        });
        high.push(Complex {
            re: e.re - twisted.re,
            im: e.im - twisted.im,
        });
    }
    low.extend(high);
    low
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 两个正弦之和，频率不在频点上。
    fn two_tones(samples: usize) -> Vec<f64> {
        (0..samples)
            .map(|t| {
                let t = t as f64 / 48_000.0;
                0.25 * libm::sin(TAU * 997.0 * t) + 0.125 * libm::sin(TAU * 9_973.0 * t)
            })
            .collect()
    }

    #[test]
    fn fft_matches_the_direct_transform() {
        let input: Vec<Complex> = (0..64_u32)
            .map(|n| Complex {
                re: libm::sin(f64::from(n) * 0.7) + 0.1 * f64::from(n % 5),
                im: libm::cos(f64::from(n) * 1.3),
            })
            .collect();
        let fast = fft(&input);
        for (k, value) in fast.iter().enumerate() {
            let (mut re, mut im) = (0.0, 0.0);
            for (n, x) in input.iter().enumerate() {
                let angle = -TAU * (k as f64) * (n as f64) / 64.0;
                re += x.re * libm::cos(angle) - x.im * libm::sin(angle);
                im += x.re * libm::sin(angle) + x.im * libm::cos(angle);
            }
            assert!(
                (value.re - re).abs() < 1e-12 && (value.im - im).abs() < 1e-12,
                "频点 {k}"
            );
        }
    }

    #[test]
    fn bands_follow_the_base_ten_third_octave_series() {
        let bands = third_octave_bands();
        assert_eq!(bands.len(), 31);
        let first = bands.first().expect("首个频带");
        let last = bands.last().expect("末个频带");
        assert!((first.center - 19.952_623).abs() < 1e-5);
        assert!((last.center - 19_952.623).abs() < 1e-2);
        assert_eq!(bands.get(17).map(|band| band.center), Some(1000.0));
        for pair in bands.windows(2) {
            let [low, high] = pair else { unreachable!() };
            assert_eq!(low.upper, high.lower);
        }
        // 频点间隔 23.4375 Hz。80 Hz 频带（70.8–89.1 Hz）内没有频点，
        // 1 kHz 频带（891.3–1122.0 Hz）含第 39 至 47 个频点。
        let analysis = Analysis::new();
        let count = |band: usize| analysis.bins.iter().filter(|&&b| b == Some(band)).count();
        assert_eq!(count(6), 0);
        assert_eq!(count(17), 9);
    }

    #[test]
    fn identical_signals_have_unbounded_snr_and_no_band_error() {
        let reference = two_tones(5000);
        let analysis = Analysis::new();
        let frames = analysis.compare(&reference, &reference);
        assert_eq!(frames.len(), 3);
        for frame in &frames {
            assert_eq!(frame.snr_db, Some(f64::INFINITY));
            assert_eq!(frame.error_db, f64::NEG_INFINITY);
            assert!(!frame.band_errors.is_empty());
            assert!(frame.band_errors.iter().all(|&(_, error)| error == 0.0));
        }
        let summary = Summary::new(&frames, &reference, &reference);
        assert_eq!(summary.overall_snr_db, Some(f64::INFINITY));
        assert_eq!(summary.silence_violations, None);
    }

    #[test]
    fn a_scaled_output_gives_the_expected_snr_and_band_error() {
        let reference = two_tones(4096);
        let output: Vec<f64> = reference.iter().map(|x| 1.01 * x).collect();
        let analysis = Analysis::new();
        let frames = analysis.compare(&reference, &output);
        let summary = Summary::new(&frames, &reference, &output);
        // 误差为 0.01 × r，SNR 为 40 dB；各频带能量误差为 20 log10(1.01)。
        let snr = summary.overall_snr_db.expect("SNR");
        assert!((snr - 40.0).abs() < 1e-9);
        let stats = summary.frame_snr.expect("逐帧 SNR");
        for value in [stats.min.value, stats.median, stats.max.value] {
            assert!((value - 40.0).abs() < 1e-9);
        }
        let expected = 20.0 * libm::log10(1.01);
        let (low, high) = summary.band_error.expect("频带误差");
        assert!((low.value - expected).abs() < 1e-9 && (high.value - expected).abs() < 1e-9);
    }

    #[test]
    fn a_missing_component_shows_up_in_its_band() {
        let reference = two_tones(2048);
        let output: Vec<f64> = (0..2048)
            .map(|t| 0.25 * libm::sin(TAU * 997.0 * t as f64 / 48_000.0))
            .collect();
        let analysis = Analysis::new();
        let frame = analysis.compare(&reference, &output).remove(0);
        let band = analysis
            .bands
            .iter()
            .position(|band| band.lower <= 9_973.0 && 9_973.0 < band.upper)
            .expect("10 kHz 频带");
        let error = frame
            .band_errors
            .iter()
            .find(|&&(index, _)| index == band)
            .map(|&(_, error)| error)
            .expect("10 kHz 频带参与统计");
        assert!(error < -60.0, "{error} dB");
        let (_, high) = frame.band_range().expect("频带范围");
        assert!(high.abs() < 0.01);
    }

    #[test]
    fn silent_references_check_for_digital_silence() {
        let reference = vec![0.0; 3000];
        let mut output = vec![0.0; 3000];
        let analysis = Analysis::new();
        let frames = analysis.compare(&reference, &output);
        assert!(
            frames
                .iter()
                .all(|frame| frame.snr_db.is_none() && frame.band_errors.is_empty())
        );
        let summary = Summary::new(&frames, &reference, &output);
        assert_eq!((summary.overall_snr_db, summary.frame_snr), (None, None));
        assert_eq!(summary.silence_violations, Some(0));
        *output.get_mut(2999).expect("末采样") = 1e-9;
        let frames = analysis.compare(&reference, &output);
        let summary = Summary::new(&frames, &reference, &output);
        assert_eq!(summary.silence_violations, Some(1));
        assert_eq!(summary.output_peak, (2999, 1e-9));
        let report = summary.render(&analysis.bands, 0.0);
        assert!(report.contains("reference is digital silence"));
        assert!(report.contains("1 decoded samples"));
    }

    #[test]
    fn the_window_selects_one_channel_at_the_given_offset() {
        // 3 声道，每个采样帧为 (t, −t, 0.5)。
        let samples: Vec<f32> = (0..10_u8)
            .flat_map(|t| {
                let t = f32::from(t) / 16.0;
                [t, -t, 0.5]
            })
            .collect();
        let window = Window {
            channels: 3,
            channel: 1,
            offset: 7,
            length: 3,
        };
        let (output, others) = window.extract(&samples).expect("区间");
        assert_eq!(output, vec![-7.0 / 16.0, -0.5, -9.0 / 16.0]);
        assert_eq!(others, 9.0 / 16.0);
        let too_long = Window {
            length: 4,
            ..window
        };
        assert!(
            too_long
                .extract(&samples)
                .is_err_and(|e| e.contains("exceeds"))
        );
        let no_channel = Window {
            channel: 3,
            ..window
        };
        assert!(
            no_channel
                .extract(&samples)
                .is_err_and(|e| e.contains("out of range"))
        );
        let huge = Window {
            offset: u64::MAX,
            ..window
        };
        assert!(huge.extract(&samples).is_err_and(|e| e.contains("exceeds")));
    }
}
