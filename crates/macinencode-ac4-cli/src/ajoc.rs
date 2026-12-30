//! 按场景文件把 1–20 路 48 kHz 单声道 WAV 编成 受限 A-JOC 码流，写出同步帧和 MP4 两种封装（ADR-0008）。
//! 需要同时开启 `spec-tables` 和 `ajoc-tables`。
//!
//! ```bash
//! macinencode ajoc [--dynamic-core|--aspx] [--core-channels 5|7|9|11|balanced|quality] [--adaptive-downmix|--fixed-downmix] [--estimate-quality] [--auto-tune [--keep LIST]] [--report-candidates] [--cbr KBPS] [--refine-with-fill] [--bands N|auto] [--sparse] [--absent] [--coarse] [--two-points] [--decorrelators N] [--reduce-bands] [--smoothing N] [--iframe-interval N] [--time-diff] [--oamd-reuse] [--md-compat N] [--playback TARGET] SCENE.txt OUT_DIR [SCALE_FACTOR]
//! ```
//!
//! 场景格式与 `macinencode object` 相同（ADR-0008 第 1 条）。静态核心的对象数上限为 15，动态核心为 20（ADR-0018）。
//! 在 `OUT_DIR` 下写出与场景文件同名的
//! `.ac4`（同步帧）和 `.mp4`，已存在的文件不会被覆盖。核心是按 TS 103 448 点声源声像渲染的下混，
//! 按块自适应比例因子量化，`SCALE_FACTOR` 为上限，缺省为 160。增益渐变只接受 `ramps r+1`，缺省只接受跳变。
//! 缺省写 ADR-0008 的静态 5.0 核心；`--dynamic-core` 改写 ADR-0009 的动态五点核心，核心谱和 dry 索引不变。
//! `--aspx` 在动态核心上改用 最小 A-SPX：核心只编码交叉子带以下的谱线，子带 59–61 由包络重建。
//! 动态核心的场景可另写一行 `lfe FILE.wav`，加入 ADR-0010 的一路独立 LFE：单声道 48 kHz，采样数与对象相同，
//! 按 ADR-0005 第 4 条预检并只传前 7 个比例因子带。
//! `--cbr KBPS` 在动态核心上按 ADR-0011 写恒定码率：`KBPS × 1000` bit/s，至多 1500。每帧在块自适应比例因子上统一
//! 加最小可行偏移，补零到该帧的字节数；TOC 写 `wait_frames = 0`，`dac4` 写 CBR 码率。
//! `--refine-with-fill` 只用于 `--cbr`，按 ADR-0019 用帧内填充逐路细化：偏移大于 0 且有填充的帧，按细化一步减少的
//! 谱域误差占本路能量的比例逐路改用小一级的偏移，重算 dry 后整帧放得下才接受，每路至多一步。已验收的自动选带档位都用
//! 统一偏移，所以与 `--bands auto` 合用时取 23 带。
//! 以下三项按 ADR-0012 改变动态核心的 dry 参数写法，缺省为 ADR-0008 的 23 带稠密矩阵：`--bands N` 取表 78 的
//! 参数带数 23、15、12、9、7、5、3 或 1；`--sparse` 允许稀疏矩阵省略零行；`--absent` 把本帧与上一帧 dry 行都为零的
//! 对象写作缺席。`--bands auto` 只用于 `--cbr`，按 ADR-0012 第 2 条取已验收档位的带数，其余取 23 带。
//! `--coarse` 按 ADR-0013 让动态核心的 dry 改用粗量化，所有对象、所有帧取表 29 的最近级；已验收的自动选带档位
//! 都是细量化，所以与 `--bands auto` 合用时取 23 带。
//! `--two-points` 按 ADR-0014 让动态核心的 dry 每帧写两个数据点，分别在参数窗口的第 0 和第 16 个时隙以阶跃生效，
//! 各自按所在半窗估计；已验收的自动选带档位都是单点，所以与 `--bands auto` 合用时同样取 23 带。
//! `--decorrelators N` 按 ADR-0015 让动态核心写 N 路去相关器（1–3）和各对象的 wet 行：只有共用核心声道的对象
//! 写非零的 wet，补上 dry 未能恢复的对象间二阶矩；wet 与 dry 共用带数、量化方式、数据点、稀疏掩码、缺席标志和时间
//! 差分。已验收的自动选带档位都没有去相关器，所以与 `--bands auto` 合用时同样取 23 带。
//! `--reduce-bands` 按 ADR-0016 让动态核心逐对象、逐帧改写较少的带数：对象的各行按表 28 展开到 64 个 QMF 子带后
//! 不变时，取写出位数最少的带数，解码结果不变；带数与上一帧不同的对象只用频率差分。不能与 `--decorrelators` 同用；
//! 已验收的自动选带档位都不约简，所以与 `--bands auto` 合用时同样取 23 带。
//! `--smoothing N` 按 ADR-0017 让动态核心的 dry 估计做时间平滑（N 为 1–15）：各参数带的二阶矩按每帧前值权重
//! N/(N + 1) 递归平均，元数据改变时整体重置，能量相差超过 4 倍的参数带单独重置；码流语法不变。已验收的自动选带档位
//! 都不平滑，所以与 `--bands auto` 合用时同样取 23 带。
//! 以下三项按 ADR-0012 写依赖帧，同样只用于动态核心，缺省每帧请求入口：`--iframe-interval N` 在第 0、1 帧和帧号为
//! N 的整数倍的帧请求随机访问入口，上混 OAMD 需要前值时顺延；`--time-diff` 让依赖帧的 dry 行对上一帧做时间差分；
//! `--oamd-reuse` 让两份 OAMD 复用上一有效块的属性，轨迹不变时每份最多连续五帧省去全部块。MP4 按实际入口写同步样本表。
//! `--core-channels N` 选择 5、7、9、11 路动态布局，默认 SIMPLE，也可与 `--aspx` 同用。
//! balanced 按预分析次序试编，quality 在保护最差对象的前提下选平均信噪比最高的合格候选。
//! 自动选路默认动态分配。手动路数可显式开启，自动路数用 --fixed-downmix 关闭。
//! --auto-tune 独立开启未锁定参数的比较。--report-candidates 向标准错误写出重放参数和失败原因。
//! TOC、dac4 和 MIME codecs 的 `md_compat` 缺省按 ADR-0020 同时核对布局与对象数。`--md-compat N` 只用于动态核心，指定不低于缺省值的 1、2、3 或 7，或观测到的 Dolby 写法 4；
//! 摘要按 `TS103190-2:v1.3.1:E.13` 报告写出的 codecs。对等级 4 和 7 另提示 DRP 4.3 的播放限制。
//! --playback 对动态核心按 ADR-0024 限定目标。无已验证的可播配置时不输出。

use macinencode_ac4_core::program::{
    AjocPcmSource, AjocSelection, SelectionError, SelectionMode, select_ajoc, tune_ajoc,
};
mod selection;
use crate::adm::{Level, Master};
use crate::outputs::Output;
use macinencode_ac4_core::{GainRamps, ObjectMetadata};
use std::ffi::OsString;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};

use macinencode_ac4_core::{
    AjocBandSelection, AjocBands, AjocConfig, AjocCoreLayout, AjocDataPoints, AjocDownmix,
    AjocEncoder, AjocOptions, AjocParameterCoding, AjocQuantization, AjocRouting, ConstantBitRate,
    CoreAllocation, EditWindow, Error, FrameDependency, MdCompat, RateControl, write_ajoc_mp4,
    write_dynamic_ajoc_mp4,
};

use crate::scene_file::{ObjectInputs, Scene, parse_scene};

pub(crate) const USAGE: &str = "usage: macinencode ajoc [--dynamic-core|--aspx] [--core-channels 5|7|9|11|balanced|quality] [--adaptive-downmix|--fixed-downmix] [--estimate-quality] [--auto-tune [--keep LIST]] [--report-candidates] [--cbr KBPS] [--refine-with-fill] \
                     [--bands N|auto] [--sparse] [--absent] [--coarse] [--two-points] [--decorrelators N] \
                     [--reduce-bands] [--smoothing N] [--iframe-interval N] [--time-diff] [--oamd-reuse] \
                     [--md-compat N] [--playback TARGET] SCENE.txt OUT_DIR [SCALE_FACTOR]";

/// 含 TOC 的整帧字节上限，与其他例程相同。写帧器另按 ADR-0008 第 7 条限制两个子流的总长度。
const FRAME_LIMIT_BYTES: usize = 16_384;

/// MIME codecs 参数：码流版本 2、presentation 版本 1，末段为两位十六进制的 `md_compat`（`TS103190-2:v1.3.1:E.13`）。
fn codecs(md_compat: u8) -> String {
    format!("ac-4.02.01.{md_compat:02x}")
}

pub(crate) fn run(args: impl Iterator<Item = OsString>) -> Result<String, String> {
    process(args, false)
}

pub(crate) fn encode_adm(args: impl Iterator<Item = OsString>) -> Result<String, String> {
    process(args, true)
}

fn process(mut args: impl Iterator<Item = OsString>, adm: bool) -> Result<String, String> {
    let mut path = None;
    let mut destination = None;
    let mut level = None;
    let mut downmix = AjocDownmix::Static;
    let mut layout = None;
    let mut mode = None;
    let mut routing = None;
    let mut estimate_quality = false;
    let mut tune = false;
    let mut keep = None;
    let mut verbose = false;
    let mut aspx = false;
    let mut rate = RateControl::Fixed;
    let mut allocation = CoreAllocation::Uniform;
    let mut bands = None;
    let mut parameters = AjocParameterCoding::DENSE;
    let mut interval = None;
    let mut dependency = FrameDependency::NONE;
    let mut md_compat = MdCompat::Minimum;
    let mut playback = None;
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--dynamic-core" | "--aspx") if downmix == AjocDownmix::Static => {
                downmix = AjocDownmix::Dynamic;
                aspx = arg == "--aspx";
            }
            Some("--estimate-quality") if !estimate_quality => estimate_quality = true,
            Some("--auto-tune") if !tune => tune = true,
            Some("--report-candidates") if !verbose => verbose = true,
            Some("--keep") if keep.is_none() => {
                let arg = args.next().ok_or(USAGE)?;
                keep = Some(selection::locks(arg.to_str().ok_or(USAGE)?)?);
            }
            Some("--adaptive-downmix") if routing.is_none() => {
                routing = Some(AjocRouting::Adaptive)
            }
            Some("--fixed-downmix") if routing.is_none() => routing = Some(AjocRouting::Fixed),
            Some("--core-channels") if layout.is_none() && mode.is_none() => {
                let value = args.next().ok_or(USAGE)?;
                match value.to_str() {
                    Some("balanced") => mode = Some(SelectionMode::Balanced),
                    Some("quality") => mode = Some(SelectionMode::HighestQuality),
                    other => {
                        layout = Some(
                            other
                                .and_then(|v| v.parse::<usize>().ok())
                                .and_then(|n| AjocCoreLayout::new(n).ok())
                                .ok_or("--core-channels takes 5, 7, 9, 11, balanced or quality")?,
                        )
                    }
                }
            }
            Some("--cbr" | "--bitrate") if rate == RateControl::Fixed => {
                let bps = args
                    .next()
                    .and_then(|text| text.to_str()?.parse::<u32>().ok()?.checked_mul(1000))
                    .ok_or("--cbr takes the bit rate in kbit/s, at most 1500")?;
                rate = RateControl::Constant(ConstantBitRate::new(bps).map_err(|e| e.to_string())?);
            }
            // 固定量化时由编码器报告（ADR-0019 第 4 条）。
            Some("--refine-with-fill") if allocation == CoreAllocation::Uniform => {
                allocation = CoreAllocation::RefineWithFill;
            }
            Some("--bands") if bands.is_none() => {
                let value = args.next();
                bands = Some(match value.as_ref().and_then(|text| text.to_str()) {
                    Some("auto") => AjocBandSelection::Automatic,
                    text => {
                        let count = text
                            .and_then(|text| text.parse::<usize>().ok())
                            .ok_or("--bands takes one of 23, 15, 12, 9, 7, 5, 3, 1 or auto")?;
                        AjocBands::new(count).map_err(|e| e.to_string())?.into()
                    }
                });
            }
            Some("--sparse") if !parameters.sparse => parameters.sparse = true,
            Some("--absent") if !parameters.absent_objects => parameters.absent_objects = true,
            Some("--coarse") if parameters.quantization == AjocQuantization::Fine => {
                parameters.quantization = AjocQuantization::Coarse;
            }
            Some("--two-points") if parameters.data_points == AjocDataPoints::One => {
                parameters.data_points = AjocDataPoints::Two;
            }
            // 超过 3 的个数交给编码器报告上限（ADR-0015 第 4 条）。
            Some("--decorrelators") if parameters.decorrelators == 0 => {
                parameters.decorrelators = args
                    .next()
                    .and_then(|text| text.to_str()?.parse::<u8>().ok())
                    .filter(|&count| count > 0)
                    .ok_or("--decorrelators takes 1, 2 or 3")?;
            }
            Some("--reduce-bands") if !parameters.reduce_bands => parameters.reduce_bands = true,
            // 超过 15 的强度交给编码器报告上限（ADR-0017 第 5 条）。
            Some("--smoothing") if parameters.smoothing == 0 => {
                parameters.smoothing = args
                    .next()
                    .and_then(|text| text.to_str()?.parse::<u8>().ok())
                    .filter(|&strength| strength > 0)
                    .ok_or("--smoothing takes a strength from 1 to 15")?;
            }
            Some("--iframe-interval") if interval.is_none() => {
                let frames = args
                    .next()
                    .and_then(|text| text.to_str()?.parse::<NonZeroU32>().ok())
                    .ok_or("--iframe-interval takes a positive number of frames")?;
                interval = Some(frames);
            }
            Some("--time-diff") if !dependency.time_differential => {
                dependency.time_differential = true;
            }
            Some("--oamd-reuse") if !dependency.oamd_reuse => dependency.oamd_reuse = true,
            Some("--playback") if playback.is_none() => {
                let arg = args.next().ok_or(USAGE)?;
                playback = Some(selection::playback(arg.to_str().ok_or(USAGE)?)?);
            }
            // 等级是否可用由编码器按核心和对象数判断（ADR-0020）。
            Some("--md-compat") if md_compat == MdCompat::Minimum => {
                md_compat = args
                    .next()
                    .and_then(|text| text.to_str()?.parse::<u8>().ok())
                    .map(MdCompat::Level)
                    .ok_or("--md-compat takes 1, 2, 3, 4 or 7")?;
            }
            Some("--level") if adm && level.is_none() => {
                level = Some(match args.next().as_deref().and_then(|s| s.to_str()) {
                    Some("3") => Level::Three,
                    Some("4") => Level::Four,
                    _ => return Err("--level requires 3 or 4".into()),
                });
            }
            Some("-o" | "--output") if adm && destination.is_none() => {
                destination = Some(Output::file(
                    args.next().ok_or("missing output path")?.into(),
                )?);
            }
            Some("--") if path.is_none() => {
                path = Some(PathBuf::from(args.next().ok_or("missing input path")?));
                break;
            }
            Some(flag) if flag.starts_with('-') => {
                return Err(format!("unexpected option {flag}\n{USAGE}"));
            }
            _ if path.is_none() => {
                path = Some(PathBuf::from(arg));
                if !adm {
                    break;
                }
            }
            _ => return Err(format!("unexpected argument: {}", arg.to_string_lossy())),
        }
    }
    let scene_path = path.ok_or(if adm { "missing ADM input" } else { USAGE })?;
    if !tune && keep.is_some() {
        return Err("--keep requires --auto-tune".to_owned());
    }
    if !tune && mode.is_none() && verbose {
        return Err("--report-candidates requires automatic selection or tuning".to_owned());
    }
    let routing = routing.unwrap_or(if mode.is_some() {
        AjocRouting::Adaptive
    } else {
        AjocRouting::Fixed
    });
    if layout.is_some() || mode.is_some() || tune {
        downmix = AjocDownmix::Dynamic;
    }
    parameters.bands = bands.unwrap_or_default();
    if let Some(frames) = interval {
        dependency.iframe_interval = frames;
    }
    let (output, scale_factor) = if adm {
        downmix = AjocDownmix::Dynamic;
        if rate == RateControl::Fixed {
            rate =
                RateControl::Constant(ConstantBitRate::new(1_500_000).map_err(|e| e.to_string())?);
        }
        (
            destination.ok_or("ADM input requires -o OUTPUT.m4a, OUTPUT.mp4 or OUTPUT.ac4")?,
            160,
        )
    } else {
        let output = Output::parse(&mut args, USAGE)?;
        let scale = match args.next() {
            Some(value) => value
                .to_str()
                .and_then(|s| s.parse::<u8>().ok())
                .ok_or("SCALE_FACTOR must be an integer in 0..=255")?,
            None => 160,
        };
        (output, scale)
    };
    if args.next().is_some() {
        return Err(USAGE.to_owned());
    }
    let (mut source, metadata, lfe, ramps, samples) = if adm {
        let master = Master::open(&scene_path, level.unwrap_or(Level::Four))
            .map_err(|e| format!("{}: {e}", scene_path.display()))?;
        let metadata = master.metadata()?;
        if layout.is_none() && mode.is_none() {
            layout = Some(match metadata.len() {
                18.. => AjocCoreLayout::Eleven,
                16..=17 => AjocCoreLayout::Nine,
                6..=15 => AjocCoreLayout::Seven,
                _ => AjocCoreLayout::Five,
            });
        }
        let samples = master.samples();
        let lfe = master.has_lfe();
        (
            Input::Adm(Box::new(master)),
            metadata,
            lfe,
            GainRamps::Reject,
            samples,
        )
    } else {
        let text = std::fs::read_to_string(&scene_path)
            .map_err(|e| format!("{}: {e}", scene_path.display()))?;
        let scene = parse_scene(&text).map_err(|e| format!("{}: {e}", scene_path.display()))?;
        let samples = ObjectInputs::open(&scene_path, &scene)?.samples();
        let lfe = scene.lfe.is_some();
        let ramps = scene.ramps;
        let metadata = scene.metadata();
        (
            Input::Wavs(&scene_path, scene),
            metadata,
            lfe,
            ramps,
            samples,
        )
    };
    let config = AjocConfig {
        downmix,
        aspx,
        lfe,
        scale_factor,
        frame_limit_bytes: FRAME_LIMIT_BYTES,
        gain_ramps: ramps,
        rate,
        allocation,
        parameters,
        dependency,
        md_compat,
    };
    let mut request = EncodeRequest {
        selection: None,
        scene_path: &scene_path,
        metadata: &metadata,
        samples,
        output,
        config,
        options: AjocOptions {
            routing,
            estimate_quality,
            playback,
        },
        show_bands: bands.is_some(),
        show_interval: interval.is_some(),
    };
    let mut layout = layout.unwrap_or_default();
    if tune || mode.is_some() {
        let mut locks = keep.unwrap_or_default();
        locks.bands |= bands.is_some();
        let result = match mode {
            Some(mode) => select_ajoc(
                &mut source,
                &metadata,
                mode,
                config,
                request.options,
                tune.then_some(locks),
            ),
            None => tune_ajoc(
                &mut source,
                &metadata,
                layout,
                config,
                request.options,
                locks,
            ),
        }
        .map_err(|error| {
            if verbose && let SelectionError::NoCandidate(trials) = &error {
                selection::trials(trials, request.options);
            }
            error.to_string()
        })?;
        selection::report(&result, &request, verbose);
        layout = result.selected().layout;
        request.config = result.selected().config;
        request.show_bands = true;
        request.selection = Some(result);
    }
    match layout {
        AjocCoreLayout::Five => encode::<5>(request, &source),
        AjocCoreLayout::Seven => encode::<7>(request, &source),
        AjocCoreLayout::Nine => encode::<9>(request, &source),
        AjocCoreLayout::Eleven => encode::<11>(request, &source),
    }
}

struct EncodeRequest<'a> {
    selection: Option<AjocSelection>,
    scene_path: &'a Path,
    metadata: &'a [ObjectMetadata],
    output: Output,
    samples: u64,
    config: AjocConfig,
    options: AjocOptions,
    show_bands: bool,
    show_interval: bool,
}

enum Input<'a> {
    Wavs(&'a Path, Scene),
    Adm(Box<Master>),
}

impl Input<'_> {
    fn stream(&self, feed: impl FnMut(&[&[f32]]) -> Result<bool, String>) -> Result<(), String> {
        match self {
            Input::Wavs(path, scene) => ObjectInputs::open(path, scene)?.stream_until(feed),
            Input::Adm(master) => master.stream(feed),
        }
    }
}

impl AjocPcmSource for Input<'_> {
    type Error = String;
    fn replay(&mut self, feed: &mut dyn FnMut(&[&[f32]]) -> bool) -> Result<(), String> {
        self.stream(|chunk| Ok(feed(chunk)))
    }
}

fn encode<const N: usize>(
    request: EncodeRequest<'_>,
    source: &Input<'_>,
) -> Result<String, String> {
    let EncodeRequest {
        selection,
        scene_path,
        metadata,
        samples,
        output,
        config,
        options,
        show_bands,
        show_interval,
    } = request;
    let AjocConfig {
        downmix,
        aspx,
        lfe,
        scale_factor,
        rate,
        allocation,
        parameters,
        dependency,
        ..
    } = config;
    let layout = AjocCoreLayout::new(N).map_err(|e| e.to_string())?;
    let stem = scene_path
        .file_stem()
        .ok_or_else(|| format!("{}: no file name", scene_path.display()))?;
    let mut encoder =
        AjocEncoder::<N>::with_options(config, metadata, options).map_err(|e| e.to_string())?;
    encoder
        .check_program_length(samples)
        .map_err(|e| e.to_string())?;
    let mut raw_frames = Vec::new();
    source.stream(|slices| {
        let frames = encoder
            .push(slices)
            .map_err(|e| frame_error(e, encoder.frames_written()))?;
        raw_frames.extend(frames);
        Ok(true)
    })?;
    let (record, analysis) = encoder
        .finish_analyzed(&mut raw_frames)
        .map_err(|e| frame_error(e, raw_frames.len()))?;
    if let Some(choice) = selection
        && (!choice.summary().matches_frames(&raw_frames)
            || choice.summary().quality.samples != record.input_samples)
    {
        return Err("final program differs from the selected trial".to_owned());
    }
    if record.input_samples != samples {
        return Err("input length changed during encoding".into());
    }
    if record.input_samples == 0 {
        return Err(format!("{}: no samples to encode", scene_path.display()));
    }

    let edit = EditWindow {
        delay: record.delay,
        samples: record.input_samples,
    };
    let saved = output.write(stem, &raw_frames, || match downmix {
        AjocDownmix::Static => {
            write_ajoc_mp4(&raw_frames, edit, downmix, metadata.len(), lfe, rate)
        }
        AjocDownmix::Dynamic => {
            write_dynamic_ajoc_mp4(&raw_frames, edit, layout, metadata.len(), lfe, rate)
        }
    })?;
    match record.md_compat {
        7 => eprintln!(
            "warning: Dolby Reference Player 4.3.0.19350 rendered silence for md_compat 7 in default, core and object modes (5.1 output)."
        ),
        4 => eprintln!(
            "warning: md_compat 4 is reserved in TS 103 190-2 v1.3.1. Dolby Reference Player 4.3.0.19350 rendered silence in default mode and audible output in explicit core and object modes (5.1 output)."
        ),
        _ => {}
    }
    if options.playback.is_none()
        && downmix == AjocDownmix::Dynamic
        && record.md_compat != 7
        && let Err(e) = macinencode_ac4_core::PlaybackTarget::Drp43Objects
            .check_timing(record.input_samples, record.iframes.get(1).copied())
    {
        eprintln!("warning: {e}");
    }
    for diagnostic in &record.gain_deviations {
        eprintln!(
            "warning: object {} at gain {:+} dB, first frame {}: predicted level deviation {:+.3} dB exceeds ±0.10 dB",
            diagnostic.object, diagnostic.gain_db, diagnostic.first_frame, diagnostic.predicted_db
        );
    }
    let core = if downmix == AjocDownmix::Static {
        "a static 5.0 core".to_owned()
    } else {
        let name = match layout {
            AjocCoreLayout::Five => "five",
            AjocCoreLayout::Seven => "seven",
            AjocCoreLayout::Nine => "nine",
            AjocCoreLayout::Eleven => "eleven",
        };
        let tools = match (aspx, lfe) {
            (false, false) => "",
            (true, false) => " with A-SPX",
            (false, true) => " with an LFE",
            (true, true) => " with A-SPX and an LFE",
        };
        format!("a dynamic {name}-point core{tools}")
    };
    let routing = analysis.routing.map_or_else(String::new, |r| {
        format!(
            ", adaptive routing ({} blocks, {} object-blocks, peak displacement {:.9}, peak diverted power {:.9}, level error {:.9} dB, motion {:.9})",
            r.blocks, r.object_blocks, r.peak_shift, r.peak_leakage, r.peak_level_error_db, r.peak_step
        )
    });
    if let Some(quality) = analysis.quality {
        let value = |db: Option<f64>| db.map_or_else(|| "silent".to_owned(), |v| format!("{v:.9}"));
        let objects = quality
            .object_snr_db
            .iter()
            .copied()
            .map(value)
            .collect::<Vec<_>>()
            .join(",");
        eprintln!(
            "estimated SNR (dB) samples={} minimum={} mean={} objects=[{}]",
            quality.samples,
            value(quality.minimum_snr_db),
            value(quality.mean_snr_db),
            objects
        );
    }
    let rate = match rate {
        RateControl::Fixed => String::new(),
        RateControl::Constant(rate) => {
            let offsets = record
                .constant_rate
                .iter()
                .map(|frame| frame.scale_factor_offset);
            let raised = offsets.clone().filter(|&offset| offset > 0).count();
            let fill: usize = record
                .constant_rate
                .iter()
                .map(|frame| frame.fill_bytes)
                .sum();
            // 余量细化另报细化的帧数和声道次数（ADR-0019 第 4 条）。
            let refined = match allocation {
                CoreAllocation::Uniform => String::new(),
                CoreAllocation::RefineWithFill => {
                    let steps: Vec<usize> = record
                        .constant_rate
                        .iter()
                        .map(|frame| frame.refined_channels.iter().filter(|&&r| r).count())
                        .collect();
                    let frames = steps.iter().filter(|&&count| count > 0).count();
                    let total: usize = steps.iter().sum();
                    format!("{frames} frames refined in {total} channel steps, ")
                }
            };
            format!(
                ", constant bit rate {} bit/s with scale factor offsets {}–{} ({raised} frames raised, \
                 {refined}{fill} fill bytes)",
                rate.bit_rate(),
                offsets.clone().min().unwrap_or(0),
                offsets.max().unwrap_or(0)
            )
        }
    };
    // 时间差分改变 dry 的码长，所以同样报告 dry 码字总量；写去相关器时另报 wet 码字总量。
    let parameters =
        if !show_bands && parameters == AjocParameterCoding::DENSE && !dependency.time_differential
        {
            String::new()
        } else {
            let dry_bits: u128 = record.dry_bits.iter().map(|&n| n as u128).sum();
            let codewords = match parameters.decorrelators {
                0 => format!("{} bytes of dry codewords", dry_bits.div_ceil(8)),
                _ => {
                    let wet_bits: u128 = record.wet_bits.iter().map(|&n| n as u128).sum();
                    format!(
                        "{} bytes of dry codewords, {} bytes of wet codewords",
                        dry_bits.div_ceil(8),
                        wet_bits.div_ceil(8)
                    )
                }
            };
            // 已验收档位只登记少于 23 的带数，所以自动选带写 23 带即没有覆盖本配置的档位。
            let selection = match parameters.bands {
                AjocBandSelection::Fixed(_) => "",
                AjocBandSelection::Automatic if record.bands == AjocBands::FULL => {
                    " (automatic, no accepted tier)"
                }
                AjocBandSelection::Automatic => " (automatic, accepted tier)",
            };
            format!(
                ", dry parameter bands {}{selection}{}{}{}{}{}{}{} ({codewords})",
                record.bands.count(),
                if parameters.sparse {
                    ", sparse rows enabled"
                } else {
                    ""
                },
                if parameters.absent_objects {
                    ", object omission enabled"
                } else {
                    ""
                },
                if parameters.quantization == AjocQuantization::Coarse {
                    ", coarse quantization"
                } else {
                    ""
                },
                if parameters.data_points == AjocDataPoints::Two {
                    ", two data points"
                } else {
                    ""
                },
                match parameters.decorrelators {
                    0 => String::new(),
                    1 => ", 1 decorrelator".to_owned(),
                    count => format!(", {count} decorrelators"),
                },
                if parameters.reduce_bands {
                    let reduced: usize = record.reduced_objects.iter().sum();
                    format!(", bands reduced in {reduced} object-frames")
                } else {
                    String::new()
                },
                match parameters.smoothing {
                    0 => String::new(),
                    strength => {
                        let smoothed: usize = record.smoothed_bands.iter().sum();
                        format!(", dry smoothing {strength} over {smoothed} band-points")
                    }
                }
            )
        };
    let dependency = if !show_interval && dependency == FrameDependency::NONE {
        String::new()
    } else {
        format!(
            ", I-frame candidate interval {} ({} I-frames){}{}",
            dependency.iframe_interval,
            record.iframes.len(),
            if dependency.time_differential {
                ", time-differential dry rows"
            } else {
                ""
            },
            if dependency.oamd_reuse {
                ", OAMD reuse"
            } else {
                ""
            }
        )
    };
    Ok(format!(
        "wrote {} frames of {} A-JOC objects over {core} for {} samples (D = {}, frame origin {}, \
         parameter window at {}, block-adaptive scale factor ceiling \
         {scale_factor}{rate}{parameters}{dependency}{routing}, codecs {}): {saved}",
        record.frames,
        metadata.len(),
        record.input_samples,
        record.delay,
        record.frame_origin,
        record.parameter_window_start,
        codecs(record.md_compat),
    ))
}

/// LFE 预检报告实际分析窗，恒定码率超限报告帧号与预算，元数据错误报告对象与采样。其余写帧错误使用下一帧的序号。
fn frame_error(error: Error, next_frame: impl std::fmt::Display) -> String {
    match error {
        Error::Metadata { .. }
        | Error::LfeOutOfBand { .. }
        | Error::DrpObjectDuration { .. }
        | Error::DrpObjectStartup { .. }
        | Error::ConstantRateBudgetExceeded { .. } => error.to_string(),
        _ => format!("frame {next_frame}: {error}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wav::tests::wav_file;

    fn write_wavs(dir: &Path, names: &[&str], samples: u16) {
        let data: Vec<u8> = (0..samples)
            .flat_map(|i| i16::try_from(i % 300).expect("小值").to_le_bytes())
            .collect();
        for name in names {
            std::fs::write(dir.join(name), wav_file(1, 1, 48_000, 16, &data)).expect("写入 WAV");
        }
    }

    /// 各路取不同种子的线性同余噪声，供需要互不相关的对象使用；`write_wavs` 的各路相同。
    fn write_noise_wavs(dir: &Path, names: &[&str], samples: u16) {
        for (seed, name) in (1_u32..).zip(names) {
            let mut state = seed;
            let data: Vec<u8> = (0..samples)
                .flat_map(|_| {
                    state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    i16::try_from(state >> 20)
                        .expect("高 12 位")
                        .wrapping_sub(2048)
                        .to_le_bytes()
                })
                .collect();
            std::fs::write(dir.join(name), wav_file(1, 1, 48_000, 16, &data)).expect("写入 WAV");
        }
    }

    fn encode_scene(dir: &Path, name: &str, scene: &str) -> Result<String, String> {
        encode_scene_with(dir, name, scene, &[])
    }

    fn encode_scene_with(
        dir: &Path,
        name: &str,
        scene: &str,
        flags: &[&str],
    ) -> Result<String, String> {
        let scene_path = dir.join(name);
        std::fs::write(&scene_path, scene).expect("写入场景");
        let args = flags
            .iter()
            .map(OsString::from)
            .chain([scene_path.into_os_string(), dir.as_os_str().to_owned()]);
        run(args)
    }

    #[test]
    fn selects_core_channels_and_preserves_five_channel_calls() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        write_wavs(dir, &["test.wav"], 2300);
        let scene = "object test.wav\nposition -1 1 1\n";
        encode_scene_with(dir, "legacy.txt", scene, &["--dynamic-core"]).unwrap();
        for (width, level) in [("5", 1), ("7", 2), ("9", 3), ("11", 7)] {
            let summary = encode_scene_with(
                dir,
                &format!("{width}.txt"),
                scene,
                &["--core-channels", width],
            )
            .unwrap();
            assert!(summary.contains(&codecs(level)));
            for ext in ["ac4", "mp4"] {
                let data = std::fs::read(dir.join(format!("{width}.{ext}"))).unwrap();
                assert!(!data.is_empty());
                if width == "5" {
                    assert_eq!(
                        data,
                        std::fs::read(dir.join(format!("legacy.{ext}"))).unwrap()
                    );
                }
            }
        }
        for flags in [
            &["--core-channels", "0"][..],
            &["--core-channels", "8"],
            &["--core-channels", "7", "--core-channels", "5"],
            &["--core-channels", "11", "--md-compat", "3"],
        ] {
            encode_scene_with(dir, "reject.txt", scene, flags).unwrap_err();
            for ext in ["ac4", "mp4"] {
                assert!(!dir.join(format!("reject.{ext}")).exists());
            }
        }
    }

    #[test]
    fn playback_constraint_never_changes_an_explicit_level_or_layout() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let scene = "object test.wav\nposition -1 1 0\n";
        write_wavs(dir, &["test.wav"], 1200);
        for (i, (flags, why)) in [
            (
                &["--core-channels", "11", "--playback", "drp-core"][..],
                "silent",
            ),
            (
                &[
                    "--core-channels",
                    "7",
                    "--md-compat",
                    "4",
                    "--playback",
                    "drp-default",
                ],
                "silent",
            ),
            (&["--playback", "drp-default"], "unverified"),
            (&["--playback", "drp-unknown"], "unknown --playback"),
            (
                &["--playback", "drp-core", "--playback", "drp-objects"],
                "unexpected option",
            ),
            (
                &[
                    "--core-channels",
                    "balanced",
                    "--md-compat",
                    "7",
                    "--playback",
                    "drp-objects",
                ],
                "4 attempted",
            ),
            (
                &[
                    "--core-channels",
                    "quality",
                    "--md-compat",
                    "7",
                    "--playback",
                    "drp-objects",
                    "--auto-tune",
                    "--report-candidates",
                ],
                "4 attempted",
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let e = encode_scene_with(dir, &format!("reject{i}.txt"), scene, flags).unwrap_err();
            assert!(e.contains(why), "{e}");
            for ext in ["ac4", "mp4"] {
                assert!(!dir.join(format!("reject{i}.{ext}")).exists());
            }
        }
        let ok = encode_scene_with(
            dir,
            "exp.txt",
            scene,
            &[
                "--playback",
                "drp-core",
                "--md-compat",
                "4",
                "--core-channels",
                "11",
            ],
        )
        .unwrap();
        assert!(ok.contains("eleven-point") && ok.contains("ac-4.02.01.04"));
        let ok = encode_scene_with(
            dir,
            "icc.txt",
            scene,
            &["--core-channels", "11", "--playback", "iclforge-objects"],
        )
        .unwrap();
        assert!(ok.contains("eleven-point") && ok.contains("ac-4.02.01.07"));
    }

    #[test]
    fn strict_drp_objects_checks_edited_length_and_actual_entry_before_output() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let plain = "object in.wav\nposition 0 1 0\n";
        let moved = "object in.wav\nposition 0 1 0\nevent 1 0 position 1 1 0\n";
        for (index, (mode, samples, scene, why)) in [
            ("7", 1056, plain, "1088"),
            ("balanced", 2048, moved, "second independent frame 2"),
            ("quality", 3041, moved, "3040 of 3041"),
        ]
        .into_iter()
        .enumerate()
        {
            write_wavs(dir, &["in.wav"], samples);
            let error = encode_scene_with(
                dir,
                &format!("bad{index}.txt"),
                scene,
                &["--core-channels", mode, "--playback", "drp-objects"],
            )
            .unwrap_err();
            assert!(error.contains(why), "{error}");
            for ext in ["ac4", "mp4"] {
                assert!(!dir.join(format!("bad{index}.{ext}")).exists());
            }
            // 可选播放器约束不改变用户未指定该目标时写出的时长。
            let result = encode_scene_with(
                dir,
                &format!("plain{index}.txt"),
                scene,
                &["--core-channels", "7"],
            )
            .unwrap();
            assert!(result.contains(&format!("for {samples} samples")));
        }
        write_wavs(dir, &["in.wav"], 3040);
        encode_scene_with(
            dir,
            "ok.txt",
            moved,
            &["--core-channels", "9", "--playback", "drp-objects"],
        )
        .unwrap();
    }

    #[test]
    fn auto_tuning_can_lock_even_explicitly_default_values() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path();
        let scene = "object a.wav\nposition 0 1 0\n";
        write_wavs(path, &["a.wav"], 1400);
        let flags = ["--core-channels", "7", "--bands", "23"];
        encode_scene_with(path, "base.txt", scene, &flags).unwrap();
        let args=[flags.as_slice(),&["--auto-tune","--keep","sparse,absent,coarse,two-points,decorrelators,reduce-bands,smoothing,refine-with-fill","--report-candidates"]].concat();
        let log = encode_scene_with(path, "locked.txt", scene, &args).unwrap();
        assert!(log.contains("dry parameter bands 23"));
        for ext in ["ac4", "mp4"] {
            assert_eq!(
                std::fs::read(path.join(format!("base.{ext}"))).unwrap(),
                std::fs::read(path.join(format!("locked.{ext}"))).unwrap()
            );
        }
        for invalid in [
            &["--keep", "sparse"][..],
            &["--auto-tune", "--keep", "unknown"],
            &["--auto-tune", "--keep", "sparse,sparse"],
        ] {
            encode_scene_with(path, "invalid.txt", scene, invalid).unwrap_err();
        }
    }

    #[test]
    fn automatic_layout_respects_compatibility_and_outputs_only_the_winner() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path();
        write_wavs(path, &["a.wav"], 2222);
        let scene = "object a.wav\nposition -1 1 1\n";
        let base = ["--core-channels", "5", "--md-compat", "1", "--bands", "7"];
        encode_scene_with(path, "manual.txt", scene, &base).unwrap();
        for mode in ["balanced", "quality"] {
            let log = encode_scene_with(
                path,
                &format!("{mode}.txt"),
                scene,
                &[
                    "--core-channels",
                    mode,
                    "--md-compat",
                    "1",
                    "--fixed-downmix",
                    "--bands",
                    "7",
                    "--report-candidates",
                ],
            )
            .unwrap();
            assert!(
                log.contains("dynamic five-point core") && log.contains("dry parameter bands 7")
            );
            for ext in ["ac4", "mp4"] {
                assert_eq!(
                    std::fs::read(path.join(format!("manual.{ext}"))).unwrap(),
                    std::fs::read(path.join(format!("{mode}.{ext}"))).unwrap()
                );
            }
        }
        let rejected = encode_scene_with(
            path,
            "reject.txt",
            scene,
            &[
                "--core-channels",
                "quality",
                "--cbr",
                "1",
                "--report-candidates",
            ],
        )
        .unwrap_err();
        assert!(
            rejected.contains("4 attempted") && rejected.contains("frame 0"),
            "{rejected}"
        );
        for ext in ["ac4", "mp4"] {
            assert!(!path.join(format!("reject.{ext}")).exists());
        }
        for flags in [
            &["--core-channels", "balanced", "--core-channels", "11"][..],
            &[
                "--core-channels",
                "quality",
                "--fixed-downmix",
                "--adaptive-downmix",
            ],
            &["--core-channels", "balanced", "--keep", "bands"],
            &["--core-channels", "5", "--report-candidates"],
        ] {
            encode_scene_with(path, "invalid.txt", scene, flags).unwrap_err();
        }
    }

    /// 从场景文件到两种封装：三个对象，含一次增益跳变；MP4 的 dac4 声明 A-JOC。
    #[test]
    fn encodes_a_three_object_scene() {
        let dir = tempfile::tempdir().expect("临时目录");
        write_wavs(dir.path(), &["left.wav", "centre.wav", "rear.wav"], 3000);
        let scene = "object left.wav\nposition -1 1 0\nobject centre.wav\nposition 0 1 0\n\
                     object rear.wav\nposition 1 -1 0\ngain -6\nevent 2048 0 gain 0\n";
        let summary = encode_scene(dir.path(), "three.txt", scene).expect("应能编码");
        assert!(
            summary.contains(
                "wrote 4 frames of 3 A-JOC objects over a static 5.0 core for 3000 samples"
            ),
            "{summary}"
        );
        assert!(summary.contains("parameter window at -736"), "{summary}");
        let sync = std::fs::read(dir.path().join("three.ac4")).expect("同步帧");
        assert_eq!(sync.get(..2), Some([0xAC, 0x41].as_slice()));
        let mp4 = std::fs::read(dir.path().join("three.mp4")).expect("MP4");
        assert!(mp4.windows(4).any(|w| w == b"dac4"));
    }

    /// `--dynamic-core` 写动态五点核心：同一场景的帧数不变，dac4 改写动态核心的对象数。
    #[test]
    fn encodes_a_dynamic_core_scene() {
        let dir = tempfile::tempdir().expect("临时目录");
        write_wavs(dir.path(), &["left.wav", "rear.wav"], 3000);
        let scene = "object left.wav\nposition -1 1 0\nobject rear.wav\nposition 1 -1 0\n";
        let summary = encode_scene_with(dir.path(), "dynamic.txt", scene, &["--dynamic-core"])
            .expect("应能编码");
        assert!(
            summary.contains(
                "wrote 4 frames of 2 A-JOC objects over a dynamic five-point core for 3000 samples"
            ),
            "{summary}"
        );
        let mp4 = std::fs::read(dir.path().join("dynamic.mp4")).expect("MP4");
        let at = mp4.windows(4).position(|w| w == b"dac4").expect("dac4 盒");
        // dac4 载荷从盒类型后开始，第 18–21 字节含子流 DSI 的 b_ajoc = 1、b_static_dmx = 0、
        // n_dmx_objects_minus1 = 4 和 n_umx_objects_minus1 = 1。
        let payload = mp4.get(at.saturating_add(4)..).expect("dac4 载荷");
        assert_eq!(
            payload.get(18..22),
            Some([0x80, 0x22, 0x40, 0x50].as_slice())
        );
    }

    /// `--aspx` 写 A-SPX 动态核心：帧数与 SIMPLE 相同，dac4 与动态核心相同，同步帧不同。
    #[test]
    fn encodes_an_aspx_core_scene() {
        let dir = tempfile::tempdir().expect("临时目录");
        write_wavs(dir.path(), &["left.wav", "rear.wav"], 3000);
        let scene = "object left.wav\nposition -1 1 0\nobject rear.wav\nposition 1 -1 0\n";
        let summary =
            encode_scene_with(dir.path(), "aspx.txt", scene, &["--aspx"]).expect("应能编码");
        assert!(
            summary.contains(
                "wrote 4 frames of 2 A-JOC objects over a dynamic five-point core with A-SPX"
            ),
            "{summary}"
        );
        encode_scene_with(dir.path(), "simple.txt", scene, &["--dynamic-core"]).expect("应能编码");
        let read = |name: &str| std::fs::read(dir.path().join(name)).expect("输出文件");
        assert_ne!(read("aspx.ac4"), read("simple.ac4"));
        let dac4 = |mp4: &[u8]| {
            let at = mp4.windows(4).position(|w| w == b"dac4").expect("dac4 盒");
            mp4.get(at..at.saturating_add(28))
                .expect("dac4 载荷")
                .to_vec()
        };
        assert_eq!(dac4(&read("aspx.mp4")), dac4(&read("simple.mp4")));
    }

    /// `lfe` 行加入动态核心的独立 LFE：TOC 的 `b_lfe` 置 1，dac4 与无 LFE 时相同；静态核心拒绝 LFE。
    #[test]
    fn encodes_a_dynamic_core_scene_with_an_lfe() {
        let dir = tempfile::tempdir().expect("临时目录");
        write_wavs(dir.path(), &["left.wav", "rear.wav"], 3000);
        // LFE 用 50 Hz 正弦，能通过 ADR-0005 第 4 条的带外功率预检。
        let low: Vec<u8> = (0..3000_u16)
            .flat_map(|i| {
                let phase = core::f64::consts::TAU * 50.0 * f64::from(i) / 48_000.0;
                ((8000.0 * phase.sin()) as i16).to_le_bytes()
            })
            .collect();
        std::fs::write(dir.path().join("low.wav"), wav_file(1, 1, 48_000, 16, &low))
            .expect("写入 WAV");
        let objects = "object left.wav\nposition -1 1 0\nobject rear.wav\nposition 1 -1 0\n";
        let scene = format!("{objects}lfe low.wav\n");
        let summary =
            encode_scene_with(dir.path(), "lfe.txt", &scene, &["--aspx"]).expect("应能编码");
        assert!(
            summary.contains(
                "wrote 4 frames of 2 A-JOC objects over a dynamic five-point core with A-SPX and an LFE"
            ),
            "{summary}"
        );
        encode_scene_with(dir.path(), "plain.txt", objects, &["--aspx"]).expect("应能编码");
        let read = |name: &str| std::fs::read(dir.path().join(name)).expect("输出文件");
        // 同步帧头 4 字节之后是 raw 帧，b_lfe 在 TOC 的第 63 位。
        let lfe_bit = |sync: &[u8]| sync.get(4 + 7).map(|byte| byte & 1);
        assert_eq!(lfe_bit(&read("lfe.ac4")), Some(1));
        assert_eq!(lfe_bit(&read("plain.ac4")), Some(0));
        let dac4 = |mp4: &[u8]| {
            let at = mp4.windows(4).position(|w| w == b"dac4").expect("dac4 盒");
            mp4.get(at..at.saturating_add(28))
                .expect("dac4 载荷")
                .to_vec()
        };
        assert_eq!(dac4(&read("lfe.mp4")), dac4(&read("plain.mp4")));
        let message =
            encode_scene(dir.path(), "static.txt", &scene).expect_err("静态核心不接受 LFE");
        assert!(message.contains("dynamic five-point core"), "{message}");
    }

    #[test]
    fn reports_the_failing_lfe_tail_window() {
        let dir = tempfile::tempdir().expect("临时目录");
        write_wavs(dir.path(), &["centre.wav"], 3000);
        // 60 Hz 底音的最后 96 个采样叠加 997 Hz，只有第二个尾窗（帧 2）超限。
        let phase = core::f64::consts::TAU / 48_000.0;
        let low: Vec<u8> = (0..3000_u16)
            .flat_map(|n| {
                let base = 0.35 * libm::cos(phase * 60.0 * (f64::from(n) + 0.5));
                let tail = n
                    .checked_sub(2904)
                    .map_or(0.0, |i| 0.2 * libm::sin(phase * 997.0 * f64::from(i)));
                ((base + tail) as f32).to_le_bytes()
            })
            .collect();
        std::fs::write(dir.path().join("low.wav"), wav_file(3, 1, 48_000, 32, &low))
            .expect("写入 LFE WAV");
        let scene = "object centre.wav\nposition 0 1 0\nlfe low.wav\n";
        let error = encode_scene_with(dir.path(), "tail.txt", scene, &["--dynamic-core"])
            .expect_err("末个分析窗应超限");
        assert!(error.starts_with("the LFE input of frame 2 "), "{error}");
    }

    /// ADR-0011：`--cbr 768` 的每帧 raw 帧长都是 4096 字节，样本长度相同，`dac4` 写 CBR 码率。
    /// 预算有余时偏移为 0；静态核心和超出上限的码率被拒绝。
    #[test]
    fn encodes_a_constant_rate_dynamic_core() {
        let dir = tempfile::tempdir().expect("临时目录");
        write_wavs(dir.path(), &["left.wav", "right.wav"], 6000);
        let scene = "object left.wav\nposition -1 1 0\nobject right.wav\nposition 1 1 0\n";
        let summary = encode_scene_with(
            dir.path(),
            "cbr.txt",
            scene,
            &["--cbr", "768", "--dynamic-core"],
        )
        .expect("应能编码");
        assert!(
            summary.contains(
                "constant bit rate 768000 bit/s with scale factor offsets 0–0 (0 frames raised"
            ),
            "{summary}"
        );
        let sync = std::fs::read(dir.path().join("cbr.ac4")).expect("同步帧");
        let mut sizes = Vec::new();
        let mut rest = sync.as_slice();
        while let [0xAC, 0x41, high, low, tail @ ..] = rest {
            let size = usize::from(u16::from_be_bytes([*high, *low]));
            sizes.push(size);
            rest = tail.get(size + 2..).expect("帧与 CRC 完整");
        }
        assert!(rest.is_empty());
        assert_eq!(sizes, [4096; 5]);
        let mp4 = std::fs::read(dir.path().join("cbr.mp4")).expect("MP4");
        let dac4 = mp4
            .windows(4)
            .position(|w| w == b"dac4")
            .and_then(|at| mp4.get(at.checked_add(4)?..at.checked_add(16)?))
            .expect("dac4 盒");
        let bits: String = dac4.iter().map(|byte| format!("{byte:08b}")).collect();
        // ac4_bitrate_dsi 在 ac4_dsi_v1 的第 25 位起：2 位模式、32 位码率、32 位精度。
        assert_eq!(bits.get(25..27), Some("01"));
        assert_eq!(bits.get(27..59), Some(format!("{:032b}", 768_000).as_str()));
        assert_eq!(bits.get(59..91), Some(format!("{:032b}", 0).as_str()));
        let error = encode_scene_with(dir.path(), "static.txt", scene, &["--cbr", "768"])
            .expect_err("静态核心不能用恒定码率");
        assert!(error.contains("dynamic five-point core"), "{error}");
        let error = encode_scene_with(dir.path(), "fast.txt", scene, &["--aspx", "--cbr", "1501"])
            .expect_err("超出 1500 kbps");
        assert!(error.contains("1501000"), "{error}");
    }

    /// ADR-0019：`--refine-with-fill` 另报细化的帧数和声道次数，填充少于统一偏移；与 `--bands auto` 合用时
    /// 不取 128 kbps 的已验收档位，回退 23 带。固定量化时由编码器报错，重复给出时报告意外的选项。
    #[test]
    fn refines_core_channels_with_the_fill() {
        let dir = tempfile::tempdir().expect("临时目录");
        let names = ["l.wav", "r.wav", "c.wav", "ls.wav", "rs.wav"];
        write_noise_wavs(dir.path(), &names, 6144);
        let scene: String = names
            .iter()
            .zip(["-1 1 0", "1 1 0", "0 1 0", "-1 0 0", "1 0 0"])
            .map(|(name, position)| format!("object {name}\nposition {position}\n"))
            .collect();
        let encode = |name: &str, flags: &[&str]| {
            encode_scene_with(dir.path(), name, &scene, flags).expect("应能编码")
        };
        // 摘要末尾的「N fill bytes)」。
        let fill = |summary: &str| -> usize {
            summary
                .split(" fill bytes)")
                .next()
                .and_then(|head| head.rsplit(' ').next())
                .and_then(|count| count.parse().ok())
                .expect("摘要报告填充字节数")
        };
        let uniform = encode("uniform.txt", &["--dynamic-core", "--cbr", "256"]);
        assert!(!uniform.contains("refined"), "{uniform}");
        let refined = encode(
            "refined.txt",
            &["--dynamic-core", "--cbr", "256", "--refine-with-fill"],
        );
        // 「F frames refined in S channel steps, 」：每个细化帧至少一步，这组输入在 256 kbps 下有帧细化不止一路。
        let (head, tail) = refined
            .split_once(" frames refined in ")
            .expect("摘要报告细化");
        let count = |text: Option<&str>| -> usize {
            text.and_then(|text| text.parse().ok()).expect("十进制计数")
        };
        let frames = count(head.rsplit(' ').next());
        let steps = count(tail.split(' ').next());
        assert!(
            tail.starts_with(&format!("{steps} channel steps, ")),
            "{refined}"
        );
        assert!(frames > 0 && steps > frames, "{refined}");
        assert!(fill(&refined) < fill(&uniform), "{uniform}\n{refined}");
        let automatic = encode(
            "automatic.txt",
            &[
                "--dynamic-core",
                "--cbr",
                "128",
                "--bands",
                "auto",
                "--refine-with-fill",
            ],
        );
        assert!(
            automatic.contains("dry parameter bands 23 (automatic, no accepted tier)"),
            "{automatic}"
        );
        let error = encode_scene_with(
            dir.path(),
            "fixed.txt",
            &scene,
            &["--dynamic-core", "--refine-with-fill"],
        )
        .expect_err("固定量化不能细化");
        assert!(
            error.contains("only supported with a constant bit rate"),
            "{error}"
        );
        let error = encode_scene_with(
            dir.path(),
            "twice.txt",
            &scene,
            &["--refine-with-fill", "--refine-with-fill"],
        )
        .expect_err("重复选项");
        assert!(
            error.contains("unexpected option --refine-with-fill"),
            "{error}"
        );
    }

    /// ADR-0012：较少的参数带数、稀疏矩阵和对象缺席都写在摘要里，同一输入的帧更短。静态核心和表 78 以外的
    /// 带数报错。
    #[test]
    fn encodes_dry_parameters_in_fewer_bands() {
        let dir = tempfile::tempdir().expect("临时目录");
        write_wavs(dir.path(), &["left.wav", "right.wav"], 6000);
        let scene = "object left.wav\nposition -1 1 0\nobject right.wav\nposition 1 1 0\n";
        let summary = encode_scene_with(dir.path(), "dense.txt", scene, &["--dynamic-core"])
            .expect("应能编码");
        assert!(!summary.contains("dry parameter"), "{summary}");
        let summary = encode_scene_with(
            dir.path(),
            "full.txt",
            scene,
            &["--bands", "23", "--dynamic-core"],
        )
        .expect("显式基线");
        assert!(
            summary.contains("dry parameter bands 23 (")
                && summary.contains("bytes of dry codewords"),
            "{summary}"
        );
        for ext in ["ac4", "mp4"] {
            let read =
                |stem: &str| std::fs::read(dir.path().join(format!("{stem}.{ext}"))).unwrap();
            assert_eq!(read("dense"), read("full"));
        }
        let summary = encode_scene_with(
            dir.path(),
            "bands.txt",
            scene,
            &["--absent", "--sparse", "--bands", "7", "--dynamic-core"],
        )
        .expect("应能编码");
        assert!(
            summary
                .contains("dry parameter bands 7, sparse rows enabled, object omission enabled ("),
            "{summary}"
        );
        let size = |name: &str| {
            std::fs::metadata(dir.path().join(name))
                .expect("同步帧")
                .len()
        };
        assert!(size("bands.ac4") < size("dense.ac4"));
        encode_scene_with(
            dir.path(),
            "one.txt",
            scene,
            &["--dynamic-core", "--bands", "1"],
        )
        .expect("单带基线");
        let summary = encode_scene_with(
            dir.path(),
            "one-sparse.txt",
            scene,
            &["--sparse", "--dynamic-core", "--bands", "1"],
        )
        .expect("单带不能从稀疏掩码获益");
        assert!(
            summary.contains("dry parameter bands 1, sparse rows enabled ("),
            "{summary}"
        );
        assert_eq!(
            std::fs::read(dir.path().join("one.ac4")).unwrap(),
            std::fs::read(dir.path().join("one-sparse.ac4")).unwrap()
        );
        let error = encode_scene_with(dir.path(), "static.txt", scene, &["--bands", "7"])
            .expect_err("静态核心不能改参数写法");
        assert!(error.contains("dynamic five-point core"), "{error}");
        let error = encode_scene_with(
            dir.path(),
            "eight.txt",
            scene,
            &["--dynamic-core", "--bands", "8"],
        )
        .expect_err("表 78 没有 8 带");
        assert!(error.contains("unsupported A-JOC band count 8"), "{error}");
    }

    /// `--coarse` 按 ADR-0013 写粗量化 dry：摘要报告量化方式和 dry 码字，同一输入的码流更短。与 `--bands auto`
    /// 合用时没有登记档位，取 23 带，与显式 `--bands 23 --coarse` 逐字节相同。静态核心和重复的选项报错。
    #[test]
    fn encodes_coarse_dry_parameters() {
        let dir = tempfile::tempdir().expect("临时目录");
        write_wavs(dir.path(), &["left.wav", "right.wav"], 6000);
        // 右前对象 +3 dB，细量化的 dry 系数取奇数级。
        let scene = "object left.wav\nposition -1 1 0\nobject right.wav\nposition 1 1 0\ngain 3\n";
        encode_scene_with(dir.path(), "fine.txt", scene, &["--dynamic-core"]).expect("细量化");
        let summary = encode_scene_with(
            dir.path(),
            "coarse.txt",
            scene,
            &["--dynamic-core", "--coarse"],
        )
        .expect("粗量化");
        assert!(
            summary.contains("dry parameter bands 23, coarse quantization (")
                && summary.contains("bytes of dry codewords"),
            "{summary}"
        );
        let read = |name: &str| std::fs::read(dir.path().join(name)).expect("输出");
        assert!(read("coarse.ac4").len() < read("fine.ac4").len());
        encode_scene_with(
            dir.path(),
            "auto.txt",
            scene,
            &[
                "--dynamic-core",
                "--cbr",
                "128",
                "--coarse",
                "--bands",
                "auto",
            ],
        )
        .expect("自动选带");
        let summary = encode_scene_with(
            dir.path(),
            "explicit.txt",
            scene,
            &[
                "--dynamic-core",
                "--cbr",
                "128",
                "--coarse",
                "--bands",
                "23",
            ],
        )
        .expect("显式 23 带");
        assert!(
            summary.contains("dry parameter bands 23, coarse quantization ("),
            "{summary}"
        );
        for ext in ["ac4", "mp4"] {
            assert_eq!(
                read(&format!("auto.{ext}")),
                read(&format!("explicit.{ext}"))
            );
        }
        let error = encode_scene_with(dir.path(), "static.txt", scene, &["--coarse"])
            .expect_err("静态核心不能改参数写法");
        assert!(error.contains("dynamic five-point core"), "{error}");
        let error = encode_scene_with(
            dir.path(),
            "twice.txt",
            scene,
            &["--dynamic-core", "--coarse", "--coarse"],
        )
        .expect_err("选项只能给一次");
        assert!(error.contains("unexpected option --coarse"), "{error}");
    }

    /// `--two-points` 按 ADR-0014 每帧写两个 dry 数据点：摘要报告数据点数和 dry 码字。定码率下核心不变，同一输入的
    /// 码流更长；可与稀疏、粗量化和时间差分合用。与 `--bands auto` 合用时没有登记档位，取 23 带，与显式
    /// `--bands 23 --two-points` 逐字节相同。静态核心和重复的选项报错。
    #[test]
    fn encodes_two_data_points() {
        let dir = tempfile::tempdir().expect("临时目录");
        write_wavs(dir.path(), &["left.wav", "right.wav"], 6000);
        let scene = "object left.wav\nposition -1 1 0\nobject right.wav\nposition 1 1 0\n";
        encode_scene_with(dir.path(), "one.txt", scene, &["--dynamic-core"]).expect("单点");
        let summary = encode_scene_with(
            dir.path(),
            "two.txt",
            scene,
            &["--dynamic-core", "--two-points"],
        )
        .expect("两点");
        assert!(
            summary.contains("dry parameter bands 23, two data points (")
                && summary.contains("bytes of dry codewords"),
            "{summary}"
        );
        let read = |name: &str| std::fs::read(dir.path().join(name)).expect("输出");
        assert!(read("two.ac4").len() > read("one.ac4").len());
        let summary = encode_scene_with(
            dir.path(),
            "combined.txt",
            scene,
            &[
                "--dynamic-core",
                "--bands",
                "7",
                "--sparse",
                "--coarse",
                "--two-points",
                "--iframe-interval",
                "4",
                "--time-diff",
            ],
        )
        .expect("组合写法");
        assert!(
            summary.contains(
                "dry parameter bands 7, sparse rows enabled, coarse quantization, two data points ("
            ) && summary.contains("time-differential dry rows"),
            "{summary}"
        );
        encode_scene_with(
            dir.path(),
            "auto.txt",
            scene,
            &[
                "--dynamic-core",
                "--cbr",
                "128",
                "--two-points",
                "--bands",
                "auto",
            ],
        )
        .expect("自动选带");
        let summary = encode_scene_with(
            dir.path(),
            "explicit.txt",
            scene,
            &[
                "--dynamic-core",
                "--cbr",
                "128",
                "--two-points",
                "--bands",
                "23",
            ],
        )
        .expect("显式 23 带");
        assert!(
            summary.contains("dry parameter bands 23, two data points ("),
            "{summary}"
        );
        for ext in ["ac4", "mp4"] {
            assert_eq!(
                read(&format!("auto.{ext}")),
                read(&format!("explicit.{ext}"))
            );
        }
        let error = encode_scene_with(dir.path(), "static.txt", scene, &["--two-points"])
            .expect_err("静态核心不能改参数写法");
        assert!(error.contains("dynamic five-point core"), "{error}");
        let error = encode_scene_with(
            dir.path(),
            "twice.txt",
            scene,
            &["--dynamic-core", "--two-points", "--two-points"],
        )
        .expect_err("选项只能给一次");
        assert!(error.contains("unexpected option --two-points"), "{error}");
    }

    /// `--decorrelators N` 按 ADR-0015 写 N 路去相关器：两个互不相关的对象同在中置时写非零的 wet，摘要报告去相关器
    /// 个数和 dry、wet 码字，定码率下同一输入的码流更长。可与带数、稀疏、缺席、粗量化、两个数据点和时间差分合用。与
    /// `--bands auto` 合用时没有登记档位，取 23 带，与显式 `--bands 23` 逐字节相同。0、非整数、超过 3、静态核心和重复的
    /// 选项报错。
    #[test]
    fn encodes_decorrelators() {
        let dir = tempfile::tempdir().expect("临时目录");
        write_noise_wavs(dir.path(), &["first.wav", "second.wav", "left.wav"], 6000);
        let scene = "object first.wav\nposition 0 1 0\nobject second.wav\nposition 0 1 0\n\
                     object left.wav\nposition -1 1 0\n";
        encode_scene_with(dir.path(), "plain.txt", scene, &["--dynamic-core"])
            .expect("不写去相关器");
        let summary = encode_scene_with(
            dir.path(),
            "one.txt",
            scene,
            &["--dynamic-core", "--decorrelators", "1"],
        )
        .expect("一路");
        assert!(
            summary.contains("dry parameter bands 23, 1 decorrelator ("),
            "{summary}"
        );
        let wet_bytes = summary
            .split_once(" bytes of wet codewords)")
            .and_then(|(head, _)| head.rsplit_once(' '))
            .and_then(|(_, count)| count.parse::<u64>().ok())
            .expect("wet 码字字节数");
        assert!(wet_bytes > 0, "{summary}");
        let read = |name: &str| std::fs::read(dir.path().join(name)).expect("输出");
        assert!(read("one.ac4").len() > read("plain.ac4").len());
        let summary = encode_scene_with(
            dir.path(),
            "combined.txt",
            scene,
            &[
                "--dynamic-core",
                "--bands",
                "7",
                "--sparse",
                "--absent",
                "--coarse",
                "--two-points",
                "--decorrelators",
                "3",
                "--iframe-interval",
                "4",
                "--time-diff",
            ],
        )
        .expect("组合写法");
        assert!(
            summary.contains(
                "dry parameter bands 7, sparse rows enabled, object omission enabled, coarse \
                 quantization, two data points, 3 decorrelators ("
            ) && summary.contains("bytes of wet codewords)")
                && summary.contains("time-differential dry rows"),
            "{summary}"
        );
        for (name, bands) in [("auto.txt", "auto"), ("explicit.txt", "23")] {
            let summary = encode_scene_with(
                dir.path(),
                name,
                scene,
                &[
                    "--dynamic-core",
                    "--cbr",
                    "128",
                    "--decorrelators",
                    "2",
                    "--bands",
                    bands,
                ],
            )
            .expect("恒定码率");
            assert!(
                summary.contains("dry parameter bands 23")
                    && summary.contains(", 2 decorrelators ("),
                "{summary}"
            );
        }
        for ext in ["ac4", "mp4"] {
            assert_eq!(
                read(&format!("auto.{ext}")),
                read(&format!("explicit.{ext}"))
            );
        }
        for value in ["0", "x", "256", "-1"] {
            let error = encode_scene_with(
                dir.path(),
                "invalid.txt",
                scene,
                &["--dynamic-core", "--decorrelators", value],
            )
            .expect_err("个数无效");
            assert!(error.contains("--decorrelators takes 1, 2 or 3"), "{error}");
        }
        let error = encode_scene_with(
            dir.path(),
            "four.txt",
            scene,
            &["--dynamic-core", "--decorrelators", "4"],
        )
        .expect_err("编码器至多用三路");
        assert!(
            error.contains("4 A-JOC decorrelators are not between 1 and 3"),
            "{error}"
        );
        let error = encode_scene_with(dir.path(), "static.txt", scene, &["--decorrelators", "1"])
            .expect_err("静态核心不能改参数写法");
        assert!(error.contains("dynamic five-point core"), "{error}");
        let error = encode_scene_with(
            dir.path(),
            "twice.txt",
            scene,
            &[
                "--dynamic-core",
                "--decorrelators",
                "1",
                "--decorrelators",
                "2",
            ],
        )
        .expect_err("选项只能给一次");
        assert!(
            error.contains("unexpected option --decorrelators"),
            "{error}"
        );
    }

    /// `--reduce-bands` 按 ADR-0016 逐对象改写较少的带数：各自独占一个锚点的对象写单带，摘要报告约简的对象帧数
    /// 和 dry 码字，定码率下同一输入的码流更短。可与带数、稀疏、缺席、粗量化、两个数据点和跨帧写法合用。与
    /// `--bands auto` 合用时没有登记档位，取 23 带，与显式 `--bands 23` 逐字节相同。与去相关器同用、静态核心和重复的
    /// 选项报错。
    #[test]
    fn encodes_reduced_bands() {
        let dir = tempfile::tempdir().expect("临时目录");
        write_noise_wavs(dir.path(), &["left.wav", "right.wav", "centre.wav"], 6000);
        let scene = "object left.wav\nposition -1 1 0\nobject right.wav\nposition 1 1 0\n\
                     object centre.wav\nposition 0 1 0\n";
        encode_scene_with(dir.path(), "plain.txt", scene, &["--dynamic-core"]).expect("不约简");
        let summary = encode_scene_with(
            dir.path(),
            "reduced.txt",
            scene,
            &["--dynamic-core", "--reduce-bands"],
        )
        .expect("约简带数");
        // 三个对象各占一个锚点，五帧都写单带。
        assert!(
            summary.contains("dry parameter bands 23, bands reduced in 15 object-frames ("),
            "{summary}"
        );
        let read = |name: &str| std::fs::read(dir.path().join(name)).expect("输出");
        assert!(read("reduced.ac4").len() < read("plain.ac4").len());
        let summary = encode_scene_with(
            dir.path(),
            "combined.txt",
            scene,
            &[
                "--dynamic-core",
                "--bands",
                "7",
                "--sparse",
                "--absent",
                "--coarse",
                "--two-points",
                "--reduce-bands",
                "--iframe-interval",
                "4",
                "--time-diff",
                "--oamd-reuse",
            ],
        )
        .expect("组合写法");
        assert!(
            summary.contains(
                "dry parameter bands 7, sparse rows enabled, object omission enabled, coarse \
                 quantization, two data points, bands reduced in 15 object-frames ("
            ) && summary.contains("time-differential dry rows"),
            "{summary}"
        );
        for (name, bands) in [("auto.txt", "auto"), ("explicit.txt", "23")] {
            let summary = encode_scene_with(
                dir.path(),
                name,
                scene,
                &[
                    "--dynamic-core",
                    "--cbr",
                    "128",
                    "--reduce-bands",
                    "--bands",
                    bands,
                ],
            )
            .expect("恒定码率");
            assert!(
                summary.contains("dry parameter bands 23")
                    && summary.contains(", bands reduced in "),
                "{summary}"
            );
        }
        for ext in ["ac4", "mp4"] {
            assert_eq!(
                read(&format!("auto.{ext}")),
                read(&format!("explicit.{ext}"))
            );
        }
        let error = encode_scene_with(
            dir.path(),
            "wet.txt",
            scene,
            &["--dynamic-core", "--reduce-bands", "--decorrelators", "1"],
        )
        .expect_err("不能与去相关器同用");
        assert!(
            error.contains("band reduction cannot be combined with decorrelators"),
            "{error}"
        );
        let error = encode_scene_with(dir.path(), "static.txt", scene, &["--reduce-bands"])
            .expect_err("静态核心不能改参数写法");
        assert!(error.contains("dynamic five-point core"), "{error}");
        let error = encode_scene_with(
            dir.path(),
            "twice.txt",
            scene,
            &["--dynamic-core", "--reduce-bands", "--reduce-bands"],
        )
        .expect_err("选项只能给一次");
        assert!(
            error.contains("unexpected option --reduce-bands"),
            "{error}"
        );
    }

    /// `--smoothing N` 按 ADR-0017 平滑 dry 估计：左前与中置之间相邻两点的对象共用这两路，平滑后码流改变，
    /// 摘要报告平滑强度、沿用前值的带数和 dry 码字。各对象独占锚点的场景按增益取值，平滑后码流不变。可与两个数据点、去相关器、带数约简
    /// 和跨帧写法合用；与 `--bands auto` 合用时取 23 带，与显式 `--bands 23` 逐字节相同。强度为 0 或超过 15、静态核心
    /// 和重复的选项报错。
    #[test]
    fn encodes_smoothed_moments() {
        let dir = tempfile::tempdir().expect("临时目录");
        write_noise_wavs(dir.path(), &["left.wav", "right.wav", "centre.wav"], 8192);
        let shared = "object left.wav\nposition -15/31 1 0\nobject centre.wav\nposition -13/31 1 0\n\
                      object right.wav\nposition 1 1 0\n";
        encode_scene_with(dir.path(), "plain.txt", shared, &["--dynamic-core"]).expect("不平滑");
        let summary = encode_scene_with(
            dir.path(),
            "smoothed.txt",
            shared,
            &["--dynamic-core", "--smoothing", "3"],
        )
        .expect("平滑");
        let smoothed = summary
            .split_once("dry parameter bands 23, dry smoothing 3 over ")
            .and_then(|(_, rest)| rest.split_once(" band-points ("))
            .and_then(|(count, _)| count.parse::<usize>().ok())
            .expect("摘要报告平滑带数");
        assert!(smoothed > 0, "{summary}");
        let read = |name: &str| std::fs::read(dir.path().join(name)).expect("输出");
        assert_ne!(read("smoothed.ac4"), read("plain.ac4"));
        let anchors = "object left.wav\nposition -1 1 0\nobject centre.wav\nposition 0 1 0\n\
                       object right.wav\nposition 1 1 0\n";
        encode_scene_with(dir.path(), "anchors.txt", anchors, &["--dynamic-core"]).expect("锚点");
        encode_scene_with(
            dir.path(),
            "smoothed-anchors.txt",
            anchors,
            &["--dynamic-core", "--smoothing", "15"],
        )
        .expect("平滑锚点");
        for ext in ["ac4", "mp4"] {
            assert_eq!(
                read(&format!("smoothed-anchors.{ext}")),
                read(&format!("anchors.{ext}"))
            );
        }
        let summary = encode_scene_with(
            dir.path(),
            "combined.txt",
            shared,
            &[
                "--dynamic-core",
                "--bands",
                "7",
                "--two-points",
                "--decorrelators",
                "1",
                "--smoothing",
                "7",
                "--iframe-interval",
                "4",
                "--time-diff",
                "--oamd-reuse",
            ],
        )
        .expect("组合写法");
        assert!(
            summary.contains(
                "dry parameter bands 7, two data points, 1 decorrelator, dry smoothing 7 over "
            ) && summary.contains("time-differential dry rows"),
            "{summary}"
        );
        encode_scene_with(
            dir.path(),
            "reduced.txt",
            shared,
            &["--dynamic-core", "--reduce-bands", "--smoothing", "1"],
        )
        .expect("与带数约简合用");
        for (name, bands) in [("auto.txt", "auto"), ("explicit.txt", "23")] {
            let summary = encode_scene_with(
                dir.path(),
                name,
                shared,
                &[
                    "--dynamic-core",
                    "--cbr",
                    "128",
                    "--smoothing",
                    "2",
                    "--bands",
                    bands,
                ],
            )
            .expect("恒定码率");
            assert!(
                summary.contains("dry parameter bands 23")
                    && summary.contains(", dry smoothing 2 over "),
                "{summary}"
            );
        }
        for ext in ["ac4", "mp4"] {
            assert_eq!(
                read(&format!("auto.{ext}")),
                read(&format!("explicit.{ext}"))
            );
        }
        for strength in ["0", "x", "-1"] {
            let error = encode_scene_with(
                dir.path(),
                "zero.txt",
                shared,
                &["--dynamic-core", "--smoothing", strength],
            )
            .expect_err("强度从 1 起");
            assert!(
                error.contains("--smoothing takes a strength from 1 to 15"),
                "{error}"
            );
        }
        let error = encode_scene_with(
            dir.path(),
            "strong.txt",
            shared,
            &["--dynamic-core", "--smoothing", "16"],
        )
        .expect_err("强度至多 15");
        assert!(
            error.contains("dry smoothing strength 16 exceeds the encoder limit 15"),
            "{error}"
        );
        let error = encode_scene_with(dir.path(), "static.txt", shared, &["--smoothing", "1"])
            .expect_err("静态核心不能平滑");
        assert!(error.contains("dynamic five-point core"), "{error}");
        let error = encode_scene_with(
            dir.path(),
            "twice.txt",
            shared,
            &["--dynamic-core", "--smoothing", "1", "--smoothing", "2"],
        )
        .expect_err("选项只能给一次");
        assert!(error.contains("unexpected option --smoothing"), "{error}");
    }

    /// `--bands auto` 只用于恒定码率。128 kbps、无 LFE、上限 160 的稠密写法取登记的 7 带，与显式 `--bands 7`
    /// 逐字节相同；相邻码率、LFE、其他上限、稀疏或缺席写法取 23 带，与不指定带数相同（ADR-0012 第 2 条）。
    #[test]
    fn selects_parameter_bands_automatically() {
        let dir = tempfile::tempdir().expect("临时目录");
        write_wavs(dir.path(), &["left.wav", "right.wav"], 6000);
        let low: Vec<u8> = (0..6000_u16)
            .flat_map(|i| {
                let phase = core::f64::consts::TAU * 50.0 * f64::from(i) / 48_000.0;
                ((8000.0 * phase.sin()) as i16).to_le_bytes()
            })
            .collect();
        std::fs::write(dir.path().join("low.wav"), wav_file(1, 1, 48_000, 16, &low))
            .expect("写入 WAV");
        let scene = "object left.wav\nposition -1 1 0\nobject right.wav\nposition 1 1 0\n";
        let with_lfe = format!("{scene}lfe low.wav\n");
        let encode = |name: &str, scene: &str, flags: &[&str], scale: &str| {
            let path = dir.path().join(name);
            std::fs::write(&path, scene).expect("写入场景");
            run(flags.iter().map(OsString::from).chain([
                path.into_os_string(),
                dir.path().as_os_str().to_owned(),
                OsString::from(scale),
            ]))
        };
        let same = |a: &str, b: &str| {
            for ext in ["ac4", "mp4"] {
                let read = |stem: &str| {
                    std::fs::read(dir.path().join(format!("{stem}.{ext}"))).expect("输出文件")
                };
                assert_eq!(read(a), read(b), "{a}.{ext}");
            }
        };
        for core in ["--dynamic-core", "--aspx"] {
            let auto = format!("tier{core}");
            let summary = encode(
                &format!("{auto}.txt"),
                scene,
                &["--bands", "auto", "--cbr", "128", core],
                "160",
            )
            .expect("登记档位");
            assert!(
                summary.contains("dry parameter bands 7 (automatic, accepted tier) ("),
                "{summary}"
            );
            let explicit = format!("seven{core}");
            encode(
                &format!("{explicit}.txt"),
                scene,
                &[core, "--cbr", "128", "--bands", "7"],
                "160",
            )
            .expect("显式 7 带");
            same(&auto, &explicit);
        }
        let fallbacks: [(&str, &str, &[&str], &str); 9] = [
            (
                "simple-127",
                scene,
                &["--dynamic-core", "--cbr", "127"],
                "160",
            ),
            (
                "simple-129",
                scene,
                &["--dynamic-core", "--cbr", "129"],
                "160",
            ),
            ("aspx-127", scene, &["--aspx", "--cbr", "127"], "160"),
            ("aspx-129", scene, &["--aspx", "--cbr", "129"], "160"),
            ("rate", scene, &["--dynamic-core", "--cbr", "256"], "160"),
            ("lfe", &with_lfe, &["--aspx", "--cbr", "128"], "160"),
            ("scale", scene, &["--dynamic-core", "--cbr", "128"], "136"),
            (
                "sparse",
                scene,
                &["--dynamic-core", "--cbr", "128", "--sparse"],
                "160",
            ),
            (
                "absent",
                scene,
                &["--aspx", "--cbr", "128", "--absent"],
                "160",
            ),
        ];
        for (name, scene, flags, scale) in fallbacks {
            let auto = format!("{name}-auto");
            let mut auto_flags = flags.to_vec();
            auto_flags.extend(["--bands", "auto"]);
            let summary =
                encode(&format!("{auto}.txt"), scene, &auto_flags, scale).expect("回退 23 带");
            assert!(
                summary.contains("dry parameter bands 23 (automatic, no accepted tier)")
                    && summary.contains("bytes of dry codewords"),
                "{summary}"
            );
            encode(&format!("{name}.txt"), scene, flags, scale).expect("缺省 23 带");
            same(&auto, name);
            let explicit = format!("{name}-b23");
            let mut fixed_flags = flags.to_vec();
            fixed_flags.extend(["--bands", "23"]);
            encode(&format!("{explicit}.txt"), scene, &fixed_flags, scale).expect("显式 23 带");
            same(&auto, &explicit);
        }
        let error = encode(
            "fixed.txt",
            scene,
            &["--dynamic-core", "--bands", "auto"],
            "160",
        )
        .expect_err("固定量化不能自动选带");
        assert!(
            error.contains("only supported with a constant bit rate"),
            "{error}"
        );
        let error = encode(
            "word.txt",
            scene,
            &["--dynamic-core", "--cbr", "128", "--bands", "fast"],
            "160",
        )
        .expect_err("不是带数");
        assert!(
            error.contains("--bands takes one of 23, 15, 12, 9, 7, 5, 3, 1 or auto"),
            "{error}"
        );
    }

    /// MP4 同步样本表列出的样本号，从 1 起；没有 `stss` 时每个样本都是同步样本，返回 `None`。
    fn sync_samples(mp4: &[u8]) -> Option<Vec<u32>> {
        let at = mp4.windows(4).position(|w| w == b"stss")?;
        // 盒类型之后依次是 version 与 flags、entry_count 和各样本号。
        let body = mp4.get(at.checked_add(8)?..)?;
        let (count, entries) = body.split_first_chunk::<4>()?;
        let count = usize::try_from(u32::from_be_bytes(*count)).ok()?;
        let (words, _) = entries.as_chunks::<4>();
        let words = words.get(..count)?;
        Some(words.iter().map(|word| u32::from_be_bytes(*word)).collect())
    }

    /// `--iframe-interval`、`--time-diff` 与 `--oamd-reuse` 按 ADR-0012 写依赖帧：摘要给出候选间隔和实际 I 帧数，
    /// MP4 只把 I 帧列入同步样本表，码流比逐帧入口短。只给间隔时 dry 写法不变，不报告 dry 码字。静态核心、非正的间隔
    /// 和重复的选项报错。
    #[test]
    fn encodes_dependent_frames() {
        let dir = tempfile::tempdir().expect("临时目录");
        write_wavs(dir.path(), &["left.wav", "right.wav"], 12_000);
        let scene = "object left.wav\nposition -1 1 0\nobject right.wav\nposition 1 1 0\n";
        let plain = encode_scene_with(dir.path(), "plain.txt", scene, &["--dynamic-core"])
            .expect("逐帧入口");
        assert!(!plain.contains("I-frame"), "{plain}");
        let summary = encode_scene_with(
            dir.path(),
            "linked.txt",
            scene,
            &[
                "--time-diff",
                "--iframe-interval",
                "4",
                "--dynamic-core",
                "--oamd-reuse",
            ],
        )
        .expect("依赖帧");
        // ceil((3392 + 12000) / 2048) = 8 帧，第 0、1、4 帧请求入口。
        assert!(summary.contains("wrote 8 frames"), "{summary}");
        assert!(
            summary.contains(
                ", I-frame candidate interval 4 (3 I-frames), time-differential dry rows, OAMD reuse, \
                 codecs"
            ) && summary.contains("bytes of dry codewords"),
            "{summary}"
        );
        let read = |name: &str| std::fs::read(dir.path().join(name)).expect("输出");
        assert!(read("linked.ac4").len() < read("plain.ac4").len());
        assert_eq!(sync_samples(&read("linked.mp4")), Some(vec![1, 2, 5]));
        assert_eq!(sync_samples(&read("plain.mp4")), None);
        let summary = encode_scene_with(
            dir.path(),
            "interval.txt",
            scene,
            &["--dynamic-core", "--iframe-interval", "3"],
        )
        .expect("只改入口");
        assert!(
            summary.contains(", I-frame candidate interval 3 (4 I-frames), codecs")
                && !summary.contains("dry codewords"),
            "{summary}"
        );
        assert_eq!(sync_samples(&read("interval.mp4")), Some(vec![1, 2, 4, 7]));
        let error = encode_scene_with(dir.path(), "static.txt", scene, &["--oamd-reuse"])
            .expect_err("静态核心不能写依赖帧");
        assert!(error.contains("dynamic five-point core"), "{error}");
        for flags in [
            &["--dynamic-core", "--iframe-interval", "0"][..],
            &["--dynamic-core", "--iframe-interval", "two"],
        ] {
            let error = encode_scene_with(dir.path(), "zero.txt", scene, flags)
                .expect_err("间隔须为正整数");
            assert!(error.contains("positive number of frames"), "{error}");
        }
        let error = encode_scene_with(
            dir.path(),
            "twice.txt",
            scene,
            &["--dynamic-core", "--time-diff", "--time-diff"],
        )
        .expect_err("选项只能给一次");
        assert!(error.contains("unexpected option --time-diff"), "{error}");
        assert!(!dir.path().join("twice.ac4").exists());
    }

    /// ADR-0018：动态核心接受至多 20 个对象。摘要按写出的 `md_compat` 报告 codecs，dac4 与之相同；`--md-compat`
    /// 指定等级。静态核心指定等级、不能标示对象数的等级、非数字和重复的选项报错，对象过多时报告核心的上限。
    #[test]
    fn encodes_twenty_objects_and_reports_md_compat() {
        let dir = tempfile::tempdir().expect("临时目录");
        let names: Vec<String> = (0..21).map(|k| format!("o{k}.wav")).collect();
        let files: Vec<&str> = names.iter().map(String::as_str).collect();
        write_wavs(dir.path(), &files, 3000);
        // 标准精度网格上的五列五行。
        let positions = ["-1", "-15/31", "0", "15/31", "1"];
        let scene = |count: usize| -> String {
            (0..count)
                .map(|k| {
                    let x = positions.get(k % 5).expect("五列");
                    let y = ["1", "15/31", "-15/31", "-1", "0"]
                        .get(k / 5)
                        .expect("五行");
                    format!("object o{k}.wav\nposition {x} {y} 0\n")
                })
                .collect()
        };
        // dac4 盒类型之后是 ac4_dsi_v1：md_compat 是第 14 字节的低 3 位。
        let dac4_md_compat = |stem: &str| {
            let mp4 = std::fs::read(dir.path().join(format!("{stem}.mp4"))).expect("MP4");
            let at = mp4.windows(4).position(|w| w == b"dac4").expect("dac4");
            mp4.get(at + 4 + 14).map(|byte| byte & 7)
        };
        for (stem, count, flags, codecs) in [
            ("static2", 2, &[][..], "ac-4.02.01.01"),
            ("dynamic15", 15, &["--dynamic-core"][..], "ac-4.02.01.01"),
            ("dynamic16", 16, &["--dynamic-core"], "ac-4.02.01.03"),
            ("dynamic20", 20, &["--aspx"], "ac-4.02.01.07"),
            (
                "level4",
                20,
                &["--dynamic-core", "--md-compat", "4"],
                "ac-4.02.01.04",
            ),
            (
                "level7",
                15,
                &["--md-compat", "7", "--dynamic-core"],
                "ac-4.02.01.07",
            ),
            (
                "level2",
                1,
                &["--dynamic-core", "--md-compat", "2"],
                "ac-4.02.01.02",
            ),
        ] {
            let summary =
                encode_scene_with(dir.path(), &format!("{stem}.txt"), &scene(count), flags)
                    .expect("应能编码");
            assert!(
                summary.contains(&format!("of {count} A-JOC objects"))
                    && summary.contains(&format!(", codecs {codecs}): ")),
                "{summary}"
            );
            let md_compat = codecs
                .get(11..)
                .and_then(|digits| u8::from_str_radix(digits, 16).ok());
            assert_eq!(dac4_md_compat(stem), md_compat, "{stem}");
        }
        let errors: [(&str, usize, &[&str], &str); 7] = [
            (
                "many",
                21,
                &["--dynamic-core"],
                "21 objects are outside the supported 1 to 20",
            ),
            (
                "static16",
                16,
                &[],
                "16 objects are outside the supported 1 to 15",
            ),
            (
                "low",
                16,
                &["--dynamic-core", "--md-compat", "1"],
                "md_compat 1 cannot signal an upmix object count of 16",
            ),
            (
                "reserved",
                1,
                &["--dynamic-core", "--md-compat", "5"],
                "md_compat 5 cannot signal an upmix object count of 1",
            ),
            (
                "static",
                1,
                &["--md-compat", "1"],
                "only supported with the dynamic five-point core",
            ),
            (
                "word",
                1,
                &["--dynamic-core", "--md-compat", "four"],
                "--md-compat takes 1, 2, 3, 4 or 7",
            ),
            (
                "twice",
                1,
                &["--dynamic-core", "--md-compat", "4", "--md-compat", "7"],
                "unexpected option --md-compat",
            ),
        ];
        for (stem, count, flags, message) in errors {
            let error = encode_scene_with(dir.path(), &format!("{stem}.txt"), &scene(count), flags)
                .expect_err("应报错");
            assert!(error.contains(message), "{stem}: {error}");
            assert!(!dir.path().join(format!("{stem}.ac4")).exists());
        }
    }

    #[test]
    fn rejects_r_step_ramps_and_too_many_objects() {
        let dir = tempfile::tempdir().expect("临时目录");
        write_wavs(dir.path(), &["a.wav"], 100);
        let message = encode_scene(
            dir.path(),
            "steps.txt",
            "ramps r\nobject a.wav\nposition 0 1 0\n",
        )
        .expect_err("不接受 R 步约定");
        assert!(message.contains("R + 1 steps"), "{message}");
        let many: String = (0..16).map(|_| "object a.wav\nposition 0 1 0\n").collect();
        let message = encode_scene(dir.path(), "many.txt", &many).expect_err("对象过多");
        assert!(
            message.contains("16 objects are outside the supported 1 to 15"),
            "{message}"
        );
        assert!(!dir.path().join("many.ac4").exists());
    }
}
