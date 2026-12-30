//! 按预定采样坐标比较参考解码器的输出与编码输入（ADR-0003 第 12 条音频层）。
//!
//! ```bash
//! cargo run --locked --release --example mono_compare -- [--band-limit HZ] [--pcm16-metrics] INPUT.wav DECODED.wav OFFSET CHANNEL [GAIN]
//! ```
//!
//! `INPUT.wav` 须为 48 kHz 单声道，`DECODED.wav` 须为 48 kHz，声道数不限。参考信号 `r[t]` 是输入采样 `t`
//! 乘以 `GAIN`（缺省为 1），与解码输出第 `CHANNEL` 个声道（从 0 起算）的采样 `OFFSET + t` 比较，不做互相关搜索。
//! Dolby Reference Player 的 MP4 取偏移 0，未裁剪同步帧取 3392。Librempeg 验收使用未裁剪同步帧，取 2625。
//!
//! `--band-limit HZ` 只统计上边界不超过该值的频带误差，并额外报告该频率以下的波形 SNR。
//! `--pcm16-metrics` 读取原生浮点解码输出，按原始采样检查数字静音，按 16 位 PCM 精度测量电平和误差。
//!
//! 第 k 帧是输入采样 `[2048k, 2048k + 2048)`。例程逐帧打印参考与误差的均方电平、SNR 和 1/3 倍频程频带能量误差的
//! 范围，再打印汇总。输入为数字静音时，输出窗口内任一声道含非零采样即返回失败。指标定义见 ADR-0003 的“单声道音频验收方法”。

use core::f64::consts::TAU;
use std::ffi::OsString;
use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

#[path = "support/wav.rs"]
mod wav;

const USAGE: &str = "usage: mono_compare [--band-limit HZ] [--pcm16-metrics] INPUT.wav DECODED.wav OFFSET CHANNEL [GAIN]";

const SAMPLE_RATE: u32 = 48_000;
/// 分析帧长，等于单声道的帧长。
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
    let options = parse_args(std::env::args_os().skip(1))?;
    compare_files(&options)
}

/// 命令行参数。
#[derive(Debug, Clone, PartialEq)]
struct Options {
    input: PathBuf,
    decoded: PathBuf,
    offset: u64,
    channel: u16,
    gain: f64,
    /// 频带误差只统计上边界不超过该频率（Hz）的频带。
    band_limit: Option<f64>,
    pcm16_metrics: bool,
}

fn parse_args(args: impl IntoIterator<Item = OsString>) -> Result<Options, String> {
    let mut args = args.into_iter().peekable();
    let mut band_limit = None;
    let mut pcm16_metrics = false;
    loop {
        if args.next_if(|arg| arg == "--band-limit").is_some() {
            band_limit = Some(
                args.next()
                    .ok_or(USAGE)?
                    .to_str()
                    .and_then(|text| text.parse::<f64>().ok())
                    .filter(|hz| hz.is_finite() && *hz > 0.0)
                    .ok_or("--band-limit must be a positive frequency in Hz")?,
            );
        } else if args.next_if(|arg| arg == "--pcm16-metrics").is_some() {
            pcm16_metrics = true;
        } else {
            break;
        }
    }
    let input = PathBuf::from(args.next().ok_or(USAGE)?);
    let decoded = PathBuf::from(args.next().ok_or(USAGE)?);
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
    Ok(Options {
        input,
        decoded,
        offset,
        channel,
        gain,
        band_limit,
        pcm16_metrics,
    })
}

fn compare_files(options: &Options) -> Result<(), String> {
    let (input_path, decoded_path) = (&options.input, &options.decoded);
    let (offset, channel, gain) = (options.offset, options.channel, options.gain);
    let input_error = |e: String| format!("{}: {e}", input_path.display());
    let decoded_error = |e: String| format!("{}: {e}", decoded_path.display());
    let input = WavFile::open(input_path).map_err(input_error)?;
    if input.header.channels != 1 || input.header.sample_rate != SAMPLE_RATE {
        return Err(format!(
            "{}: expected 48000 Hz mono, found {} Hz with {} channels",
            input_path.display(),
            input.header.sample_rate,
            input.header.channels
        ));
    }
    let length = input.frames();
    if length == 0 {
        return Err(format!("{}: no samples to compare", input_path.display()));
    }
    let input = input
        .read_window(0, length, 0, false)
        .map_err(input_error)?;
    let silent = input.nonzero == 0;
    let mut reference = input.selected;
    for (index, sample) in reference.iter_mut().enumerate() {
        *sample *= gain;
        if !sample.is_finite() {
            return Err(input_error(format!(
                "non-finite reference after gain at sample {index}, channel 0"
            )));
        }
    }
    let decoded = WavFile::open(decoded_path).map_err(decoded_error)?;
    let header = decoded.header;
    if options.pcm16_metrics && header.encoding != wav::Encoding::Float32 {
        return Err(decoded_error(
            "--pcm16-metrics requires the original float32 WAV".to_owned(),
        ));
    }
    if header.sample_rate != SAMPLE_RATE {
        return Err(format!(
            "{}: expected 48000 Hz, found {} Hz",
            decoded_path.display(),
            header.sample_rate
        ));
    }
    let available = decoded.frames();
    let output = decoded
        .read_window(offset, length, channel, options.pcm16_metrics)
        .map_err(decoded_error)?;
    let analysis = Analysis::new(options.band_limit);
    let frames = analysis.compare(&reference, &output.selected);
    let summary = Summary::new(&frames, &reference, &output.selected);

    println!("input: {}: {length} samples", input_path.display());
    let mask = header.channel_mask.map_or_else(
        || "no channel mask".to_owned(),
        |mask| format!("mask {mask:#010x}"),
    );
    println!(
        "decoded: {}: {} channels ({mask}), {available} samples per channel",
        decoded_path.display(),
        header.channels
    );
    println!(
        "window: channel {channel}, decoded samples [{offset}, {offset} + {length}), gain {gain}"
    );
    println!(
        "unmeasured bands (no FFT bins), center Hz: {}",
        analysis.unmeasured_bands()
    );
    if options.pcm16_metrics {
        println!("decoded metrics: PCM16, digital silence checked on original float32 samples");
    }
    if let Some(limit) = options.band_limit {
        println!(
            "bands not judged (upper edge above {limit} Hz), center Hz: {}",
            analysis.excluded_bands()
        );
    }
    println!("frame    ref_db    err_db    snr_db  band_min  band_max");
    for (index, frame) in frames.iter().enumerate() {
        let (low, high) = frame
            .band_range()
            .map_or((None, None), |(low, high)| (Some(low), Some(high)));
        println!(
            "{index:>5} {:>9} {:>9} {:>9} {:>9} {:>9}",
            show(Some(frame.reference_db)),
            show(Some(frame.error_db)),
            show(frame.fullband.snr_db()),
            show(low),
            show(high)
        );
    }
    print!("{}", summary.render(&analysis.bands, output.others_peak));
    if silent {
        if output.nonzero != 0 {
            return Err(decoded_error(format!(
                "digital silence failed: {} nonzero samples across all channels in the window",
                output.nonzero
            )));
        }
        println!("digital silence: every sample across all channels in the window is 0");
    }
    Ok(())
}

#[derive(Debug)]
struct WavFile {
    header: wav::Wav,
    reader: BufReader<File>,
    regular_file: bool,
}

/// 频谱分析只需所选声道。其余声道保留峰值，静音计数覆盖窗口内全部声道。
#[derive(Debug)]
struct WindowSamples {
    selected: Vec<f64>,
    others_peak: f64,
    nonzero: u64,
}

impl WavFile {
    fn open(path: &Path) -> Result<Self, String> {
        let file = File::open(path).map_err(|e| e.to_string())?;
        let metadata = file.metadata().map_err(|e| e.to_string())?;
        let regular_file = metadata.is_file();
        let mut reader = BufReader::new(file);
        let header = wav::read_header(&mut reader, regular_file.then_some(metadata.len()))?;
        Ok(Self {
            header,
            reader,
            regular_file,
        })
    }

    fn frame_bytes(&self) -> usize {
        usize::from(self.header.channels).saturating_mul(self.header.encoding.bytes())
    }

    fn frames(&self) -> u64 {
        self.header
            .data_bytes
            .checked_div(self.frame_bytes() as u64)
            .expect("已校验 WAV 块对齐")
    }

    fn read_window(
        mut self,
        offset: u64,
        length: u64,
        channel: u16,
        pcm16_metrics: bool,
    ) -> Result<WindowSamples, String> {
        let channels = self.header.channels;
        if channel >= channels {
            return Err(format!(
                "CHANNEL {channel} is out of range for {channels} channels"
            ));
        }
        let available = self.frames();
        let Some(end) = offset.checked_add(length).filter(|&end| end <= available) else {
            return Err(format!(
                "the window [{offset}, {offset} + {length}) exceeds the {available} samples per channel"
            ));
        };
        let frame_bytes = self.frame_bytes();
        let skip_bytes = offset
            .checked_mul(frame_bytes as u64)
            .ok_or("window byte offset overflows")?;
        if skip_bytes != 0 && self.regular_file {
            let start = self
                .reader
                .stream_position()
                .map_err(|e| e.to_string())?
                .checked_add(skip_bytes)
                .ok_or("window file offset overflows")?;
            self.reader
                .seek(SeekFrom::Start(start))
                .map_err(|e| e.to_string())?;
        } else {
            wav::skip(&mut self.reader, skip_bytes)?;
        }

        let mut output = WindowSamples {
            selected: Vec::new(),
            others_peak: 0.0,
            nonzero: 0,
        };
        let length = usize::try_from(length).map_err(|_| "window does not fit in memory")?;
        output
            .selected
            .try_reserve_exact(length)
            .map_err(|e| format!("window: {e}"))?;
        // WAV 块对齐存于 u16，64 KiB 缓冲区至少容纳一个交织采样帧。
        let block_frames = 65_536_usize
            .checked_div(frame_bytes)
            .expect("已校验 WAV 块对齐");
        let mut buffer = vec![0; length.min(block_frames).saturating_mul(frame_bytes)];
        for start in (offset..end).step_by(block_frames) {
            let count = usize::try_from(end.saturating_sub(start))
                .unwrap_or(usize::MAX)
                .min(block_frames);
            let bytes = buffer
                .get_mut(..count.saturating_mul(frame_bytes))
                .ok_or("invalid WAV block length")?;
            self.reader
                .read_exact(bytes)
                .map_err(|e| format!("data chunk: {e}"))?;
            let samples = self.header.encoding.decode(bytes, std::convert::identity);
            for (t, frame) in (start..).zip(samples.chunks_exact(usize::from(channels))) {
                for (index, &sample) in frame.iter().enumerate() {
                    if !sample.is_finite() {
                        return Err(format!("non-finite PCM at sample {t}, channel {index}"));
                    }
                    output.nonzero = output.nonzero.saturating_add(u64::from(sample != 0.0));
                    let sample = if pcm16_metrics {
                        (sample * 32_768.0)
                            .round_ties_even()
                            .clamp(f64::from(i16::MIN), f64::from(i16::MAX))
                            / 32_768.0
                    } else {
                        sample
                    };
                    if index == usize::from(channel) {
                        output.selected.push(sample);
                    } else {
                        output.others_peak = output.others_peak.max(sample.abs());
                    }
                }
            }
        }
        if end == available {
            wav::skip(&mut self.reader, self.header.data_bytes % 2)?;
        }
        Ok(output)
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
    /// 频带误差只统计上边界不超过该频率（Hz）的频带；`None` 表示全部统计。
    band_limit: Option<f64>,
}

/// 一帧的比较结果。
#[derive(Debug, Clone, PartialEq)]
struct FrameReport {
    /// 参考信号的均方电平，单位 dB，满幅为 1。
    reference_db: f64,
    /// 误差 `y − r` 的均方电平。
    error_db: f64,
    fullband: SnrEnergy,
    passband: Option<SnrEnergy>,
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
    fn new(band_limit: Option<f64>) -> Self {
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
            band_limit,
        }
    }

    /// 该频带的误差是否参与统计。
    fn judged(&self, band: usize) -> bool {
        self.band_limit
            .is_none_or(|limit| self.bands.get(band).is_some_and(|band| band.upper <= limit))
    }

    /// 因上边界超过 `band_limit` 而不统计误差的频带。
    fn excluded_bands(&self) -> String {
        self.bands
            .iter()
            .enumerate()
            .filter(|&(index, _)| !self.judged(index))
            .map(|(_, band)| format!("{:.2}", band.center))
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// 无 FFT 频点的频带与参考能量低于门限的频带分别报告。
    fn unmeasured_bands(&self) -> String {
        self.bands
            .iter()
            .enumerate()
            .filter(|(index, _)| !self.bins.contains(&Some(*index)))
            .map(|(_, band)| format!("{:.2}", band.center))
            .collect::<Vec<_>>()
            .join(", ")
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
                // 入选门限按全部频带的带内总能量计算，再跳过不统计的频带。
                let band_errors = energies
                    .iter()
                    .enumerate()
                    .filter(|&(band, &(energy, _))| {
                        energy > 0.0 && energy >= floor && self.judged(band)
                    })
                    .map(|(band, &(energy, decoded))| (band, power_db(decoded / energy)))
                    .collect();
                FrameReport {
                    reference_db: power_db(reference_power / samples),
                    error_db: power_db(error_power / samples),
                    fullband: SnrEnergy {
                        reference: reference_power,
                        error: error_power,
                    },
                    passband: self
                        .band_limit
                        .map(|hz| passband_energy(reference, output, hz)),
                    band_errors,
                }
            })
            .collect()
    }

    /// 两路信号加窗后的各频带能量，依次为参考和输出。
    fn band_energies(&self, reference: &[f64], output: &[f64]) -> Vec<(f64, f64)> {
        let spectrum =
            |signal: &[f64]| real_spectrum(self.window.iter().zip(signal).map(|(w, x)| w * x));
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

/// 2048 点实信号 FFT。末帧补零，所有帧使用同一归一化。
fn real_spectrum(samples: impl Iterator<Item = f64>) -> Vec<Complex> {
    let mut input = vec![Complex { re: 0.0, im: 0.0 }; FRAME];
    for (slot, sample) in input.iter_mut().zip(samples) {
        slot.re = sample;
    }
    fft(&input)
}

#[derive(Debug, Default, Clone, Copy, PartialEq)]
struct SnrEnergy {
    reference: f64,
    error: f64,
}

impl SnrEnergy {
    fn snr_db(self) -> Option<f64> {
        (self.reference > 0.0).then(|| power_db(self.reference / self.error))
    }
}

/// 矩形窗保留帧首尾的波形误差。实谱内点有一对共轭频点，直流和 Nyquist 各计一次。
fn passband_energy(reference: &[f64], output: &[f64], limit_hz: f64) -> SnrEnergy {
    let signal = real_spectrum(reference.iter().copied());
    let residual = real_spectrum(output.iter().zip(reference).map(|(y, r)| y - r));
    let mut energy = SnrEnergy::default();
    for (k, (r, e)) in signal.iter().zip(&residual).take(FRAME / 2 + 1).enumerate() {
        if k as f64 * BIN_HZ >= limit_hz {
            break;
        }
        let weight = if k == 0 || k == FRAME / 2 { 1.0 } else { 2.0 };
        energy.reference += weight * r.norm_sqr();
        energy.error += weight * e.norm_sqr();
    }
    energy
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

#[derive(Debug, Clone, PartialEq)]
struct SnrSummary {
    overall_db: Option<f64>,
    frames: Option<SnrStats>,
}

impl SnrSummary {
    fn new(energies: impl Iterator<Item = SnrEnergy>) -> Self {
        let mut total = SnrEnergy::default();
        let mut snrs = Vec::new();
        for (frame, energy) in energies.enumerate() {
            total.reference += energy.reference;
            total.error += energy.error;
            if let Some(value) = energy.snr_db() {
                snrs.push(AtFrame { frame, value });
            }
        }
        snrs.sort_by(|a, b| a.value.total_cmp(&b.value));
        let frames = snrs.first().zip(snrs.last()).and_then(|(&min, &max)| {
            snrs.get(snrs.len().saturating_sub(1) / 2)
                .map(|median| SnrStats {
                    min,
                    median: median.value,
                    max,
                })
        });
        Self {
            overall_db: total.snr_db(),
            frames,
        }
    }

    fn render(&self, prefix: &str) -> String {
        let mut text = self.overall_db.map_or_else(
            || format!("{prefix}overall SNR: none (zero reference power)\n"),
            |snr| format!("{prefix}overall SNR: {} dB\n", show(Some(snr))),
        );
        if let Some(SnrStats { min, median, max }) = self.frames {
            text.push_str(&format!(
                "{prefix}frame SNR: min {} dB (frame {}), median {} dB, max {} dB (frame {})\n",
                show(Some(min.value)),
                min.frame,
                show(Some(median)),
                show(Some(max.value)),
                max.frame
            ));
        }
        text
    }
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
    fullband_snr: SnrSummary,
    passband_snr: Option<SnrSummary>,
    /// 所有统计频带中能量误差的最小值和最大值。
    band_error: Option<(BandError, BandError)>,
    reference_peak: f64,
    /// 输出峰值的位置（相对窗口起点）和绝对值。
    output_peak: (usize, f64),
}

impl Summary {
    fn new(frames: &[FrameReport], reference: &[f64], output: &[f64]) -> Self {
        let fullband_snr = SnrSummary::new(frames.iter().map(|frame| frame.fullband));
        let mut passband = frames.iter().filter_map(|frame| frame.passband).peekable();
        let passband_snr = passband.peek().is_some().then(|| SnrSummary::new(passband));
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
            fullband_snr,
            passband_snr,
            band_error,
            reference_peak: reference.iter().map(|x| x.abs()).fold(0.0, f64::max),
            output_peak,
        }
    }

    fn render(&self, bands: &[Band], others_peak: f64) -> String {
        let band_name = |band: usize| {
            bands.get(band).map_or_else(
                || format!("band {band}"),
                |band| format!("{:.0} Hz band", band.center),
            )
        };
        let mut text = self.fullband_snr.render("");
        if let Some(snr) = &self.passband_snr {
            text.push_str(&snr.render("passband "));
        }
        let mut line = |line: String| {
            text.push_str(&line);
            text.push('\n');
        };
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

    fn window_options(input: &Path, decoded: &Path, offset: u64, channel: u16) -> Options {
        Options {
            input: input.into(),
            decoded: decoded.into(),
            offset,
            channel,
            gain: 1.0,
            band_limit: None,
            pcm16_metrics: false,
        }
    }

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
        let analysis = Analysis::new(None);
        let count = |band: usize| analysis.bins.iter().filter(|&&b| b == Some(band)).count();
        assert_eq!(count(6), 0);
        assert_eq!(count(17), 9);
        assert_eq!(analysis.unmeasured_bands(), "19.95, 31.62, 39.81, 79.43");
    }

    #[test]
    fn identical_signals_have_unbounded_snr_and_no_band_error() {
        let reference = two_tones(5000);
        let analysis = Analysis::new(None);
        let frames = analysis.compare(&reference, &reference);
        assert_eq!(frames.len(), 3);
        for frame in &frames {
            assert_eq!(frame.fullband.snr_db(), Some(f64::INFINITY));
            assert_eq!(frame.error_db, f64::NEG_INFINITY);
            assert!(!frame.band_errors.is_empty());
            assert!(frame.band_errors.iter().all(|&(_, error)| error == 0.0));
        }
        let summary = Summary::new(&frames, &reference, &reference);
        assert_eq!(summary.fullband_snr.overall_db, Some(f64::INFINITY));
    }

    #[test]
    fn a_scaled_output_gives_the_expected_snr_and_band_error() {
        let reference = two_tones(4096);
        let output: Vec<f64> = reference.iter().map(|x| 1.01 * x).collect();
        let analysis = Analysis::new(None);
        let frames = analysis.compare(&reference, &output);
        let summary = Summary::new(&frames, &reference, &output);
        // 误差为 0.01 × r，SNR 为 40 dB；各频带能量误差为 20 log10(1.01)。
        let snr = summary.fullband_snr.overall_db.expect("SNR");
        assert!((snr - 40.0).abs() < 1e-9);
        let stats = summary.fullband_snr.frames.expect("逐帧 SNR");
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
        let analysis = Analysis::new(None);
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
    fn digital_silence_requires_zero_in_every_channel_of_the_window() {
        let dir = tempfile::tempdir().unwrap();
        let input = dir.path().join("silence.wav");
        let decoded = dir.path().join("5.1.wav");
        std::fs::write(&input, wav::tests::wav_file(1, 1, SAMPLE_RATE, 16, &[0; 4])).unwrap();
        let write_output = |frames: [[i16; 6]; 4]| {
            let data: Vec<_> = frames
                .into_iter()
                .flatten()
                .flat_map(i16::to_le_bytes)
                .collect();
            std::fs::write(&decoded, wav::tests::wav_file(1, 6, SAMPLE_RATE, 16, &data)).unwrap();
        };
        // 比较区间为 [1, 3)。区间前后的非零采样不参与计数。
        let mut frames = [[0; 6]; 4];
        frames[0][2] = 1;
        frames[3][0] = -1;
        write_output(frames);
        assert_eq!(
            compare_files(&window_options(&input, &decoded, 1, 2)),
            Ok(())
        );
        for channel in [0, 2] {
            let mut leaking = frames;
            *leaking[2].get_mut(channel).unwrap() = 1;
            write_output(leaking);
            let error = compare_files(&window_options(&input, &decoded, 1, 2)).unwrap_err();
            assert!(
                error.contains("1 nonzero samples across all channels"),
                "{error}"
            );
        }
    }

    #[test]
    fn pcm16_metrics_preserve_native_float_silence_and_round_ties_to_even() {
        let dir = tempfile::tempdir().unwrap();
        let input = dir.path().join("silent.wav");
        let decoded = dir.path().join("float.wav");
        std::fs::write(&input, wav::tests::wav_file(1, 1, SAMPLE_RATE, 16, &[0; 2])).unwrap();
        let mut options = window_options(&input, &decoded, 1, 1);
        options.pcm16_metrics = true;
        let write = |channels, samples: &[f32]| {
            let data: Vec<_> = samples
                .iter()
                .flat_map(|sample| sample.to_le_bytes())
                .collect();
            std::fs::write(
                &decoded,
                wav::tests::wav_file(3, channels, SAMPLE_RATE, 32, &data),
            )
            .unwrap();
        };
        let tiny = 0.25_f32 / 32_768.0;
        write(2, &[tiny, tiny, 0.0, -0.0]);
        assert_eq!(compare_files(&options), Ok(()));
        for leaked in [[tiny, 0.0], [0.0, -tiny]] {
            write(2, &[tiny, tiny, leaked[0], leaked[1]]);
            assert!(
                compare_files(&options)
                    .unwrap_err()
                    .contains("1 nonzero samples")
            );
        }
        write(2, &[0.0, 0.0, f32::NAN, 0.0]);
        assert!(
            compare_files(&options)
                .unwrap_err()
                .contains("non-finite PCM at sample 1, channel 0")
        );
        let lsb = 1.0 / 32_768.0;
        write(1, &[0.5 * lsb, -1.5 * lsb, 2.5 * lsb, 1.0, -1.5]);
        let window = WavFile::open(&decoded)
            .unwrap()
            .read_window(0, 5, 0, true)
            .unwrap();
        assert_eq!(window.nonzero, 5);
        assert_eq!(
            window.selected,
            [
                0.0,
                -2.0 / 32_768.0,
                2.0 / 32_768.0,
                32_767.0 / 32_768.0,
                -1.0
            ]
        );
        options.decoded = input;
        assert!(
            compare_files(&options)
                .unwrap_err()
                .contains("original float32 WAV")
        );
    }

    #[test]
    fn rejects_nonfinite_pcm_at_the_absolute_sample_and_channel() {
        let dir = tempfile::tempdir().unwrap();
        let input = dir.path().join("reference.wav");
        let decoded = dir.path().join("decoded.wav");
        let write = |path: &Path, channels: u16, samples: &[f32]| {
            let data: Vec<_> = samples.iter().flat_map(|x| x.to_le_bytes()).collect();
            std::fs::write(
                path,
                wav::tests::wav_file(3, channels, SAMPLE_RATE, 32, &data),
            )
            .unwrap();
        };
        write(&decoded, 2, &[0.0; 6]);
        for nonfinite in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            write(&input, 1, &[0.5, nonfinite]);
            let error = compare_files(&window_options(&input, &decoded, 1, 0)).unwrap_err();
            assert!(
                error.contains("reference.wav: non-finite PCM at sample 1, channel 0"),
                "{error}"
            );
        }
        write(&input, 1, &[0.5, 0.5]);
        for (samples, channel) in [
            ([0.0, 0.0, 0.5, 0.0, f32::NAN, 0.0], 0),
            ([0.0, 0.0, 0.5, 0.0, 0.5, f32::INFINITY], 1),
        ] {
            write(&decoded, 2, &samples);
            let error = compare_files(&window_options(&input, &decoded, 1, 0)).unwrap_err();
            assert!(
                error.contains(&format!(
                    "decoded.wav: non-finite PCM at sample 2, channel {channel}"
                )),
                "{error}"
            );
        }
        write(
            &decoded,
            2,
            &[f32::NAN, 0.0, 0.5, 0.0, 0.5, 0.0, f32::INFINITY, 0.0],
        );
        assert_eq!(
            compare_files(&window_options(&input, &decoded, 1, 0)),
            Ok(())
        );
    }

    #[test]
    fn resolves_one_int32_lsb_above_half_scale() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("one-lsb.wav");
        let pcm = (1_073_741_825_i32).to_le_bytes();
        std::fs::write(&path, wav::tests::wav_file(1, 1, SAMPLE_RATE, 32, &pcm)).unwrap();
        let output = WavFile::open(&path)
            .unwrap()
            .read_window(0, 1, 0, false)
            .unwrap();
        let frames = Analysis::new(None).compare(&[0.5], &output.selected);
        let snr = Summary::new(&frames, &[0.5], &output.selected)
            .fullband_snr
            .overall_db
            .unwrap();
        assert!((snr - 180.617_997_398_389).abs() < 1e-10, "{snr}");
    }

    #[test]
    fn the_window_selects_one_channel_at_the_given_offset() {
        // 3 声道，每个采样帧为 (t, −t, 0.5)。
        let data: Vec<u8> = (0..10_u8)
            .flat_map(|t| {
                let t = f32::from(t) / 16.0;
                [t, -t, 0.5]
            })
            .flat_map(f32::to_le_bytes)
            .collect();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("three-channels.wav");
        std::fs::write(&path, wav::tests::wav_file(3, 3, SAMPLE_RATE, 32, &data)).unwrap();
        let read = |offset, length, channel| {
            WavFile::open(&path)
                .unwrap()
                .read_window(offset, length, channel, false)
        };
        let output = read(7, 3, 1).expect("区间");
        assert_eq!(output.selected, vec![-7.0 / 16.0, -0.5, -9.0 / 16.0]);
        assert_eq!(output.others_peak, 9.0 / 16.0);
        assert!(read(7, 4, 1).is_err_and(|e| e.contains("exceeds")));
        assert!(read(7, 3, 3).is_err_and(|e| e.contains("out of range")));
        assert!(read(u64::MAX, 3, 1).is_err_and(|e| e.contains("exceeds")));
    }

    /// 997 Hz 与 19 kHz 两个正弦组成的一帧。
    fn low_and_high_tones(low: f64, high: f64) -> Vec<f64> {
        (0..2048)
            .map(|t| {
                let t = t as f64 / 48_000.0;
                low * libm::sin(TAU * 997.0 * t) + high * libm::sin(TAU * 19_000.0 * t)
            })
            .collect()
    }

    #[test]
    fn band_limit_skips_upper_bands_but_keeps_them_in_the_energy_floor() {
        let top = third_octave_bands()
            .len()
            .checked_sub(1)
            .expect("至少一个频带");
        // 输出缺少 19 kHz 分量，相当于只在 18 kHz 以下可信的解码器。
        let reference = low_and_high_tones(0.25, 0.25);
        let output = low_and_high_tones(0.25, 0.0);
        let full = Analysis::new(None).compare(&reference, &output).remove(0);
        let limited_analysis = Analysis::new(Some(18_000.0));
        let limited = limited_analysis.compare(&reference, &output).remove(0);
        let top_error = full
            .band_errors
            .iter()
            .find(|&&(band, _)| band == top)
            .map(|&(_, error)| error)
            .expect("不设上限时顶频带入选");
        assert!(top_error < -60.0, "{top_error} dB");
        let expected: Vec<_> = full
            .band_errors
            .iter()
            .copied()
            .filter(|&(band, _)| band != top)
            .collect();
        assert!(!expected.is_empty());
        assert_eq!(limited.band_errors, expected);
        assert_eq!(limited.fullband, full.fullband);
        assert_eq!(limited_analysis.excluded_bands(), "19952.62");
        assert_eq!(Analysis::new(None).excluded_bands(), "");

        // 能量几乎全在不统计的频带时，低频带仍按全部频带的总能量判断是否入选：
        // 997 Hz 比 19 kHz 低 40 dB，低于 −30 dB 的入选门限。
        let reference = low_and_high_tones(0.0025, 0.25);
        let frame = limited_analysis.compare(&reference, &reference).remove(0);
        assert!(frame.band_errors.is_empty(), "{:?}", frame.band_errors);
    }

    #[test]
    fn passband_snr_detects_a_sample_delay_and_excludes_the_cutoff_bin() {
        let tone = |hz, n| libm::cos(TAU * hz * n / f64::from(SAMPLE_RATE));
        let reference: Vec<_> = (0..FRAME)
            .map(|n| tone(6000.0, n as f64) + tone(18_000.0, n as f64))
            .collect();
        let aligned: Vec<_> = (0..FRAME).map(|n| tone(6000.0, n as f64)).collect();
        let delayed: Vec<_> = (0..FRAME).map(|n| tone(6000.0, n as f64 - 1.0)).collect();
        assert!(
            passband_energy(&reference, &aligned, 18_000.0)
                .snr_db()
                .unwrap()
                > 220.0
        );
        let expected = -20.0 * libm::log10(2.0 * libm::sin(TAU / 16.0));
        let actual = passband_energy(&reference, &delayed, 18_000.0)
            .snr_db()
            .unwrap();
        assert!((expected - actual).abs() < 1e-9, "{actual}");
    }

    #[test]
    fn full_spectrum_snr_matches_time_domain_for_dc_nyquist_and_a_partial_frame() {
        let mut reference = vec![0.0; FRAME];
        reference.extend((0..FRAME).map(|n| if n % 2 == 0 { 0.75 } else { -0.25 }));
        reference.push(0.5);
        let mut output = reference.clone();
        *output.first_mut().unwrap() = 0.25;
        *output.get_mut(FRAME).unwrap() = 0.0;
        *output.last_mut().unwrap() = 0.0;
        let reports = Analysis::new(Some(25_000.0)).compare(&reference, &output);
        let summary = Summary::new(&reports, &reference, &output);
        let band = summary.passband_snr.unwrap();
        let expected = power_db(
            reference.iter().map(|x| x * x).sum::<f64>() / (0.25 * 0.25 + 0.75 * 0.75 + 0.5 * 0.5),
        );
        assert!((band.overall_db.unwrap() - expected).abs() < 1e-10);
        let stats = band.frames.unwrap();
        assert_eq!(
            (stats.min.frame, stats.min.value, stats.median),
            (2, 0.0, 0.0)
        );
        assert!((stats.max.value - summary.fullband_snr.frames.unwrap().max.value).abs() < 1e-10);
        let silent = passband_energy(&[0.0], &[0.0], 18_000.0);
        assert_eq!(silent.snr_db(), None);
    }

    #[test]
    fn parses_the_optional_band_limit_before_the_positional_arguments() {
        let parse = |args: &[&str]| parse_args(args.iter().map(|arg| OsString::from(*arg)));
        let plain = parse(&["in.wav", "out.wav", "2625", "0"]).expect("不设上限");
        assert_eq!(plain.band_limit, None);
        assert!(!plain.pcm16_metrics);
        for flags in [
            ["--pcm16-metrics", "--band-limit", "18000"],
            ["--band-limit", "18000", "--pcm16-metrics"],
        ] {
            let arguments = [flags.as_slice(), &["in.wav", "out.wav", "0", "2"]].concat();
            let options = parse(&arguments).unwrap();
            assert!(options.pcm16_metrics);
            assert_eq!(options.band_limit, Some(18_000.0));
        }
        assert_eq!((plain.offset, plain.channel, plain.gain), (2625, 0, 1.0));
        let limited = parse(&[
            "--band-limit",
            "18000",
            "in.wav",
            "out.wav",
            "0",
            "2",
            "0.5",
        ])
        .expect("设频带上限");
        assert_eq!(limited.band_limit, Some(18_000.0));
        assert_eq!(
            (limited.input, limited.decoded, limited.gain),
            (PathBuf::from("in.wav"), PathBuf::from("out.wav"), 0.5)
        );
        for bad in ["0", "-1", "NaN", "inf", "18 kHz"] {
            assert!(
                parse(&["--band-limit", bad, "in.wav", "out.wav", "0", "2"])
                    .is_err_and(|e| e.contains("--band-limit")),
                "{bad}"
            );
        }
        assert!(parse(&["--band-limit"]).is_err_and(|e| e.starts_with("usage")));
        assert!(
            parse(&["in.wav", "out.wav", "0", "2", "1", "--band-limit"])
                .is_err_and(|e| e.starts_with("usage"))
        );
    }
}
