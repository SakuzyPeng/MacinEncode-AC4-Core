//! M1 与 M2 配置的 `raw_ac4_frame` 写出。
//!
//! M1 的字段取值逐项来自 ADR-0003 第 2–6 条：bitstream_version 2，单 presentation，一个声道式子流组，单声道 SIMPLE，
//! 每帧都是 I 帧。每帧有两个子流：子流 0 是音频子流，子流 1 是 presentation 子流。
//!
//! M2 按 ADR-0004 第 2–8 条把子流组改为直接编码的动态对象：每个对象一个单声道音频子流，与 M1 的音频子流逐字节相同，
//! 其后依次是 OAMD 子流和 presentation 子流。帧结构、presentation 和 EMDF 的其余字段与 M1 相同。
//!
//! ADR-0005 的声道式 5.1 沿用 M1 的两个子流，音频子流改为 SIMPLE 模式的 `5_X_channel_element`：五个全带声道
//! 各自写 M1 的 ASF 长帧语法，LFE 写 `sf_info_lfe`。
//!
//! ADR-0008 的 M3 也只有两个子流：A-JOC 音频子流的 `audio_data_ajoc` 依次写不含 LFE 的 5.0 核心、只有 dry 子矩阵的
//! `ajoc`、对话增强配置和 OAMD 的定时与动态数据，OAMD 公共数据在 TOC 中。开启 `ajoc-tables` 时可用。
//! 只写当前语法分支实际传输的字段，不提供开启其他工具的接口。
//!
//! 谱数据由 [`LongFrameSpectrum`] 给出，其中已是编码好的位，写帧时不查码表。
//!
//! 长度字段由子结构的实际长度得出：`audio_size` 和 `substream_size` 以字节计，`tools_metadata_size` 和
//! `drc_metadata_size` 以位计。各段先写进单独的 [`BitWriter`]，量出长度再拼接。出错时整帧作废。

#[cfg(feature = "ajoc-tables")]
use crate::ajoc::{AjocDiffCoding, AjocMatrix, AjocQuantization, write_ajoc_huff_data};
use crate::bits::BitWriter;
use crate::error::{Error, Result};
use crate::oamd::{OamdFrame, write_oamd_common_data, write_oamd_substream};
#[cfg(feature = "ajoc-tables")]
use crate::oamd::{ObjectTrim, write_object_major_dyndata, write_timing_data};

/// 每帧对应的输入采样数：48 kHz 下 `frame_rate_index = 13` 的帧长（`TS103190-1:v1.4.1:4.3.3.2.6` 表 83）。
pub const FRAME_LENGTH: u32 = 2048;

/// 采样率，对应 `fs_index = 1`（`TS103190-1:v1.4.1:4.3.3.2.5` 表 82）。
pub const SAMPLE_RATE: u32 = 48_000;

/// `bitstream_version = 2`（`TS103190-2:v1.3.1:6.3.2.1.1`）。
const BITSTREAM_VERSION: u64 = 2;
/// `fs_index = 1`，48 kHz。
const FS_INDEX: u64 = 1;
/// `frame_rate_index = 13`，每帧 2048 采样。
const FRAME_RATE_INDEX: u64 = 13;
/// `dialnorm_bits = 124`，即 −31 dBFS（`TS103190-1:v1.4.1:4.3.12.2.1`）。取值是 ADR-0003 第 5 条的工程选择。
const DIALNORM_BITS: u64 = 124;
/// M2 一帧可载的对象数（ADR-0004 第 1 条）。
pub const MAX_OBJECTS: usize = 2;

/// 5.1 的声道数。声道依次是 L、R、C、LFE、Ls、Rs，与 WAVE 的 5.1 声道顺序一致（ADR-0005 第 7 条）。
pub const FIVE_ONE_CHANNELS: usize = 6;

/// M3 一帧可上混的对象数：`n_fullband_upmix_signals_minus1` 不用扩展位（ADR-0008 第 1 条）。
pub const MAX_AJOC_OBJECTS: usize = 15;

/// M3 静态核心的声道数，依次为 L、R、C、Ls、Rs，也是 dry 矩阵各列的顺序（ADR-0008 第 3 条）。
pub const AJOC_CORE_CHANNELS: usize = 5;

/// M3 每组 dry 参数的参数带数，即 `ajoc_num_bands_code = 0`（`TS103190-2:v1.3.1:6.3.6.2.3` 表 78）。
pub const AJOC_PARAMETER_BANDS: usize = 23;

/// 一个对象一帧的 dry 参数：每路核心声道、每个参数带一个细量化索引 `mtx_dry_q`（0–100）。
pub type AjocDryRow = [[u8; AJOC_PARAMETER_BANDS]; AJOC_CORE_CHANNELS];

/// M2 与声道式 5.1 每帧子流的互操作上限，按 Dolby Reference Player 4.3.0.19350 的实解边界取值
/// （ADR-0004、ADR-0005）。计入帧内全部子流的字节，即 TOC 中各 `substream_size` 之和。
/// TOC 单独计入调用方的整帧上限。
const SUBSTREAM_PAYLOAD_LIMIT_BYTES: usize = 8192;

/// LFE 的 `max_sfb[0]` 上限：`sf_info_lfe` 中该字段占 `n_msfbl_bits = 3` 位
/// （`TS103190-1:v1.4.1:4.2.7.2` 表 35、`TS103190-1:v1.4.1:4.3.6.2.1` 表 106）。
pub const LFE_MAX_SFB: u8 = 7;

/// 子流组的组成。子流在 `substream_index_table` 中依次是音频子流、OAMD 子流（仅 M2）和 presentation 子流。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Layout {
    /// M1：一个声道式的单声道子流（ADR-0003 第 2 条）。
    Mono,
    /// M2：1 或 2 个各载一个动态对象的单声道子流（ADR-0004 第 2 条）。
    Objects { count: usize, oamd_ndot: bool },
    /// ADR-0005：一个声道式的 5.1 子流。
    FiveOne,
    /// ADR-0008：一个载 5.0 核心和 1–15 个上混对象的 A-JOC 子流。`independent` 即 `b_iframe_global`。
    Ajoc { objects: usize, independent: bool },
}

impl Layout {
    /// 音频子流数。
    const fn audio_substreams(self) -> usize {
        match self {
            Self::Mono | Self::FiveOne => 1,
            Self::Ajoc { .. } => 1,
            Self::Objects { count, .. } => count,
        }
    }

    /// presentation 子流的序号，排在音频子流和 OAMD 子流之后。
    const fn presentation_index(self) -> usize {
        match self {
            Self::Mono | Self::FiveOne => 1,
            Self::Ajoc { .. } => 1,
            Self::Objects { count, .. } => count.saturating_add(1),
        }
    }
}

/// 音频子流 `audio_data_chan` 中的声道元素。
#[derive(Debug, Clone, Copy)]
enum AudioElement<'a> {
    /// M1 和 M2 的 `single_channel_element`。
    Mono(&'a LongFrameSpectrum),
    /// ADR-0005 的 `5_X_channel_element`，谱依次是 L、R、C、LFE、Ls、Rs。
    FiveOne(&'a [LongFrameSpectrum; FIVE_ONE_CHANNELS]),
    /// ADR-0008 的 `audio_data_ajoc`。
    #[cfg(feature = "ajoc-tables")]
    Ajoc(AjocContent<'a>),
}

/// `audio_data_ajoc` 的内容（ADR-0008 第 3 条）。
#[cfg(feature = "ajoc-tables")]
#[derive(Debug, Clone, Copy)]
struct AjocContent<'a> {
    core: &'a [LongFrameSpectrum; AJOC_CORE_CHANNELS],
    dry: &'a [AjocDryRow],
    oamd: &'a OamdFrame,
}

/// `sequence_counter` 的取值（`TS103190-1:v1.4.1:4.3.3.2.2`）。
///
/// 编码器不得写出大于 1020 的值。计数逐帧加 1，到 1020 后回到 1；0 只出现在首帧（拼接后的首帧也写 0）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SequenceCounter(u16);

impl SequenceCounter {
    /// 编码器可以写出的最大值。
    pub const MAX: u16 = 1020;

    /// 首帧的计数 0。MP4 中第一个 sample 也取 0（`TS103190-2:v1.3.1:E.2`）。
    pub const FIRST: Self = Self(0);

    /// 校验并构造计数。
    ///
    /// # Errors
    ///
    /// `value` 大于 1020 时返回 [`Error::SequenceCounterOutOfRange`]。
    pub const fn new(value: u16) -> Result<Self> {
        if value > Self::MAX {
            Err(Error::SequenceCounterOutOfRange { value })
        } else {
            Ok(Self(value))
        }
    }

    /// 计数值。
    #[must_use]
    pub const fn value(self) -> u16 {
        self.0
    }

    /// 下一帧的计数：加 1，到 1020 后回到 1。
    #[must_use]
    pub const fn next(self) -> Self {
        match self.0.checked_add(1) {
            Some(value) if value <= Self::MAX => Self(value),
            _ => Self(1),
        }
    }
}

/// 单声道 ASF 长帧的谱数据（`TS103190-1:v1.4.1:4.2.8`），SNF 关闭。
///
/// 保存的是编码好的位：
///
/// - [`LongFrameSpectrum::zero`] 是全零谱：`max_sfb[0] = 0`，不传分段、谱线和比例因子差分，不需要码表。
/// - 非零谱由 `LongFrameSpectrum::quantize` 量化并做 Huffman 编码。它需要开启 `spec-tables` feature，
///   并使用本地生成的码表（ADR-0003 第 10 条）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LongFrameSpectrum {
    /// `max_sfb[0]`，不超过 63。
    max_sfb: u8,
    reference_scale_factor: u8,
    /// `asf_section_data()` 与 `asf_spectral_data()`。
    sections_and_lines: BitWriter,
    /// `asf_scalefac_data()` 中 `reference_scale_factor` 之后的 `dpcm_sf` 码字。
    scale_factor_deltas: BitWriter,
}

impl LongFrameSpectrum {
    /// 全零谱。`reference_scale_factor` 照常写出 8 位（`TS103190-1:v1.4.1:4.2.8.5`），但没有频带会用到它。
    #[must_use]
    pub const fn zero(reference_scale_factor: u8) -> Self {
        Self {
            max_sfb: 0,
            reference_scale_factor,
            sections_and_lines: BitWriter::empty(),
            scale_factor_deltas: BitWriter::empty(),
        }
    }

    /// ASF 编码的结果，由 `asf` 模块构造。`max_sfb` 在 1–63 内，两段位串的含义见各字段。
    /// 不开启码表时，测试用它构造合成的位串，检查写帧器拷贝各段的位置。
    #[cfg(any(test, feature = "spec-tables"))]
    pub(crate) const fn from_coded(
        max_sfb: u8,
        reference_scale_factor: u8,
        sections_and_lines: BitWriter,
        scale_factor_deltas: BitWriter,
    ) -> Self {
        Self {
            max_sfb,
            reference_scale_factor,
            sections_and_lines,
            scale_factor_deltas,
        }
    }

    /// 写进 `asf_scalefac_data` 的 `reference_scale_factor`。
    #[must_use]
    pub const fn reference_scale_factor(&self) -> u8 {
        self.reference_scale_factor
    }
}

/// 写出一帧 M1 的 `raw_ac4_frame`（`TS103190-1:v1.4.1:4.2.1`），总长不超过 `limit_bytes`。
///
/// 帧内依次是 `ac4_toc`、音频子流和 presentation 子流，不写 `fill_area`。
///
/// # Errors
///
/// - 帧或任一子结构超过 `limit_bytes`：[`Error::CapacityExceeded`]。
/// - `limit_bytes` 换算成位数时溢出：[`Error::CapacityTooLarge`]。
pub fn write_raw_frame(
    sequence_counter: SequenceCounter,
    spectrum: &LongFrameSpectrum,
    limit_bytes: usize,
) -> Result<Vec<u8>> {
    let substreams = [
        audio_substream(AudioElement::Mono(spectrum), limit_bytes)?,
        presentation_substream(Layout::Mono, limit_bytes)?,
    ];
    assemble(sequence_counter, Layout::Mono, &substreams, limit_bytes)
}

/// 写出一帧 ADR-0005 声道式 5.1 的 `raw_ac4_frame`，总长不超过 `limit_bytes`。
///
/// `spectra` 依次是 L、R、C、LFE、Ls、Rs 的谱。帧内依次是 `ac4_toc`、音频子流和 presentation 子流，
/// 不写 `fill_area`。每帧都是 I 帧。
///
/// # Errors
///
/// - LFE 谱的 `max_sfb` 超过 [`LFE_MAX_SFB`]：[`Error::LfeBandsOutOfRange`]。
/// - 两个子流合计超过 8192 字节：[`Error::FiveOnePayloadTooLarge`]。
/// - 帧或任一子结构超过 `limit_bytes`：[`Error::CapacityExceeded`]。
/// - `limit_bytes` 换算成位数时溢出：[`Error::CapacityTooLarge`]。
pub fn write_five_one_frame(
    sequence_counter: SequenceCounter,
    spectra: &[LongFrameSpectrum; FIVE_ONE_CHANNELS],
    limit_bytes: usize,
) -> Result<Vec<u8>> {
    let [_, _, _, lfe, _, _] = spectra;
    if lfe.max_sfb > LFE_MAX_SFB {
        return Err(Error::LfeBandsOutOfRange {
            max_sfb: lfe.max_sfb,
        });
    }
    let substreams = [
        audio_substream(AudioElement::FiveOne(spectra), limit_bytes)?,
        presentation_substream(Layout::FiveOne, limit_bytes)?,
    ];
    if let Some(bytes) = oversized_substream_payload(&substreams) {
        return Err(Error::FiveOnePayloadTooLarge {
            bytes,
            limit_bytes: SUBSTREAM_PAYLOAD_LIMIT_BYTES,
        });
    }
    assemble(sequence_counter, Layout::FiveOne, &substreams, limit_bytes)
}

/// 写出一帧 M2 的 `raw_ac4_frame`（ADR-0004），总长不超过 `limit_bytes`。
///
/// `spectra` 按对象顺序给出每个对象本体的谱，`oamd` 是这一帧的 OAMD，其中每块的对象顺序与 `spectra` 相同。
/// 帧内依次是 `ac4_toc`、各对象的音频子流、OAMD 子流和 presentation 子流，不写 `fill_area`。
///
/// # Errors
///
/// - 对象数不是 1 或 2：[`Error::UnsupportedObjectCount`]。
/// - `oamd` 每块的对象数与 `spectra` 不同：[`Error::ObjectSubstreamMismatch`]。
/// - 序号 0 的首帧需要前帧元数据：[`Error::FirstFrameNeedsPreroll`]。
/// - 音频、OAMD 与 presentation 子流合计超过 8192 字节：[`Error::SubstreamPayloadTooLarge`]。
/// - 帧或任一子结构超过 `limit_bytes`：[`Error::CapacityExceeded`]。
/// - `limit_bytes` 换算成位数时溢出：[`Error::CapacityTooLarge`]。
pub fn write_object_frame(
    sequence_counter: SequenceCounter,
    spectra: &[LongFrameSpectrum],
    oamd: &OamdFrame,
    limit_bytes: usize,
) -> Result<Vec<u8>> {
    let objects = spectra.len();
    if objects == 0 || objects > MAX_OBJECTS {
        return Err(Error::UnsupportedObjectCount {
            objects,
            max: MAX_OBJECTS,
        });
    }
    if oamd.objects() != objects {
        return Err(Error::ObjectSubstreamMismatch {
            substreams: objects,
            oamd_objects: oamd.objects(),
        });
    }
    let oamd_ndot = oamd.is_independent();
    if sequence_counter == SequenceCounter::FIRST && !oamd_ndot {
        return Err(Error::FirstFrameNeedsPreroll);
    }
    let layout = Layout::Objects {
        count: objects,
        oamd_ndot,
    };
    let mut substreams = Vec::with_capacity(objects.saturating_add(2));
    for spectrum in spectra {
        substreams.push(audio_substream(AudioElement::Mono(spectrum), limit_bytes)?);
    }
    substreams.push(write_oamd_substream(oamd, limit_bytes)?);
    substreams.push(presentation_substream(layout, limit_bytes)?);
    if let Some(bytes) = oversized_substream_payload(&substreams) {
        return Err(Error::SubstreamPayloadTooLarge {
            bytes,
            limit_bytes: SUBSTREAM_PAYLOAD_LIMIT_BYTES,
        });
    }
    assemble(sequence_counter, layout, &substreams, limit_bytes)
}

/// 写出一帧 M3 的 `raw_ac4_frame`（ADR-0008），总长不超过 `limit_bytes`。
///
/// `core` 依次是 5.0 核心 L、R、C、Ls、Rs 的谱。`dry` 按对象顺序给出各对象的细量化 dry 索引，列与 `core` 同序；
/// `oamd` 是这一帧的 OAMD，每块的对象顺序与 `dry` 相同。帧内依次是 `ac4_toc`、A-JOC 音频子流和 presentation 子流，
/// 不写 `fill_area`。OAMD 需要前值的帧写作依赖帧，A-JOC 参数只用频率差分，不另外产生依赖。
///
/// # Errors
///
/// - 对象数不是 1–15：[`Error::UnsupportedObjectCount`]。
/// - `oamd` 每块的对象数与 `dry` 不同：[`Error::AjocObjectMismatch`]。
/// - 序号 0 的首帧需要前帧元数据：[`Error::FirstFrameNeedsPreroll`]。
/// - dry 索引超过 100：[`Error::AjocIndexOutOfRange`]。
/// - 两个子流合计超过 8192 字节：[`Error::SubstreamPayloadTooLarge`]。
/// - 帧或任一子结构超过 `limit_bytes`：[`Error::CapacityExceeded`]。
/// - `limit_bytes` 换算成位数时溢出：[`Error::CapacityTooLarge`]。
#[cfg(feature = "ajoc-tables")]
pub fn write_ajoc_frame(
    sequence_counter: SequenceCounter,
    core: &[LongFrameSpectrum; AJOC_CORE_CHANNELS],
    dry: &[AjocDryRow],
    oamd: &OamdFrame,
    limit_bytes: usize,
) -> Result<Vec<u8>> {
    let objects = dry.len();
    if objects == 0 || objects > MAX_AJOC_OBJECTS {
        return Err(Error::UnsupportedObjectCount {
            objects,
            max: MAX_AJOC_OBJECTS,
        });
    }
    if oamd.objects() != objects {
        return Err(Error::AjocObjectMismatch {
            parameter_rows: objects,
            oamd_objects: oamd.objects(),
        });
    }
    let independent = oamd.is_independent();
    if sequence_counter == SequenceCounter::FIRST && !independent {
        return Err(Error::FirstFrameNeedsPreroll);
    }
    let layout = Layout::Ajoc {
        objects,
        independent,
    };
    let content = AjocContent { core, dry, oamd };
    let substreams = [
        audio_substream(AudioElement::Ajoc(content), limit_bytes)?,
        presentation_substream(layout, limit_bytes)?,
    ];
    if let Some(bytes) = oversized_substream_payload(&substreams) {
        return Err(Error::SubstreamPayloadTooLarge {
            bytes,
            limit_bytes: SUBSTREAM_PAYLOAD_LIMIT_BYTES,
        });
    }
    assemble(sequence_counter, layout, &substreams, limit_bytes)
}

/// 一帧全部子流的合计字节数超过互操作上限时，返回实际字节数。
fn oversized_substream_payload(substreams: &[Vec<u8>]) -> Option<usize> {
    let bytes = substreams
        .iter()
        .map(Vec::len)
        .fold(0, usize::saturating_add);
    (bytes > SUBSTREAM_PAYLOAD_LIMIT_BYTES).then_some(bytes)
}

/// 写出 TOC，再按序号接上各子流。
fn assemble(
    sequence_counter: SequenceCounter,
    layout: Layout,
    substreams: &[Vec<u8>],
    limit_bytes: usize,
) -> Result<Vec<u8>> {
    let sizes: Vec<usize> = substreams.iter().map(Vec::len).collect();
    let mut frame = BitWriter::new(limit_bytes)?;
    write_toc(&mut frame, sequence_counter, layout, &sizes)?;
    for substream in substreams {
        frame.write_bytes(substream)?;
    }
    frame.finish()
}

/// `ac4_toc`（`TS103190-2:v1.3.1:6.2.1.1`），结尾已字节对齐。
fn write_toc(
    w: &mut BitWriter,
    sequence_counter: SequenceCounter,
    layout: Layout,
    substream_sizes: &[usize],
) -> Result<()> {
    w.write_bits(BITSTREAM_VERSION, 2)?;
    w.write_bits(u64::from(sequence_counter.value()), 10)?;
    w.write_bool(false)?; // b_wait_frames
    w.write_bits(FS_INDEX, 1)?;
    w.write_bits(FRAME_RATE_INDEX, 4)?;
    // presentation 子流逐帧独立，对象码流由 OAMD 决定全局 I 帧（`TS103190-2:v1.3.1:6.3.2.1.3`）。
    let independent = match layout {
        Layout::Mono | Layout::FiveOne => true,
        Layout::Objects { oamd_ndot, .. } => oamd_ndot,
        Layout::Ajoc { independent, .. } => independent,
    };
    w.write_bool(independent)?; // b_iframe_global
    w.write_bool(true)?; // b_single_presentation
    w.write_bool(false)?; // b_payload_base
    w.write_bool(false)?; // b_program_id，bitstream_version > 1 时出现
    write_presentation_v1_info(w, layout)?;
    // total_n_substream_groups = 1（`TS103190-2:v1.3.1:6.3.2.1.8`）。
    write_substream_group_info(w, layout)?;
    write_substream_index_table(w, substream_sizes)?;
    w.byte_align();
    Ok(())
}

/// 读回本配置 TOC 中的同步标志（`TS103190-2:v1.3.1:6.2.1.1`）。
/// 版本 2 的 10 位序号后依次是 b_wait_frames、fs_index、4 位帧率索引和 b_iframe_global。
pub(crate) fn toc_sync_flag(raw: &[u8]) -> Option<bool> {
    let &[version_seq, seq_rate, flags, ..] = raw else {
        return None;
    };
    let rate_index = ((seq_rate & 0b11) << 2) | (flags >> 6);
    let fixed_header = u64::from(version_seq >> 6) == BITSTREAM_VERSION
        && seq_rate & 0x08 == 0
        && u64::from((seq_rate >> 2) & 1) == FS_INDEX
        && u64::from(rate_index) == FRAME_RATE_INDEX;
    fixed_header.then_some(flags & 0x20 != 0)
}

/// 读回 ADR-0008 固定配置的 TOC。先取可变字段，再用同一写帧语法核对完整 TOC 和载荷边界。
/// 不依赖谱或 Huffman 码表，因而也可单独复用已有的 M3 帧。
pub(crate) fn ajoc_sample_info(raw: &[u8]) -> Option<(usize, bool)> {
    // 此子集的 substream_index_table 从第 80 位开始。在它之前，序号占位 2..12，
    // n_fullband_upmix_signals_minus1 占位 69..73（TS103190-2:v1.3.1:6.2.1.9）。
    // 其他布局的位偏移不同，由下方的完整 TOC 对照排除。
    let (&[seq_hi, seq_lo, _, _, _, _, _, _, count_hi, count_lo], table) =
        raw.split_first_chunk::<10>()?;
    let seq = (u16::from_be_bytes([seq_hi, seq_lo]) >> 4) & 0x03ff;
    let counter = SequenceCounter::new(seq).ok()?;
    let count_minus_one = (u16::from_be_bytes([count_hi, count_lo]) >> 7) & 15;
    let objects = usize::from(count_minus_one).checked_add(1)?;
    let independent = toc_sync_flag(raw)?;
    let mut bits = table
        .iter()
        .flat_map(|byte| (0..8).rev().map(move |shift| (byte >> shift) & 1));
    let mut read = |width: usize| {
        (0..width).try_fold(0_usize, |value, _| {
            Some((value << 1) | usize::from(bits.next()?))
        })
    };
    if objects > MAX_AJOC_OBJECTS || read(2)? != 2 {
        return None;
    }
    let mut sizes = [0; 2];
    for size in &mut sizes {
        let extended = read(1)? != 0;
        let low = read(10)?;
        let mut high = 0_usize;
        if extended {
            // variable_bits(2)，每个续组前将 (值 + 1) 乘以 4。
            loop {
                high = high.checked_add(read(2)?)?;
                if high > SUBSTREAM_PAYLOAD_LIMIT_BYTES >> 10 {
                    return None;
                }
                if read(1)? == 0 {
                    break;
                }
                high = high.checked_add(1)?.checked_mul(4)?;
            }
        }
        *size = low.checked_add(high << 10)?;
    }
    let [audio, presentation] = sizes;
    let payload = audio.checked_add(presentation)?;
    if audio == 0 || presentation == 0 || payload > SUBSTREAM_PAYLOAD_LIMIT_BYTES {
        return None;
    }
    let header_len = raw.len().checked_sub(payload)?;
    let mut header = BitWriter::new(header_len).ok()?;
    write_toc(
        &mut header,
        counter,
        Layout::Ajoc {
            objects,
            independent,
        },
        &sizes,
    )
    .ok()?;
    (header.finish().ok()? == raw.get(..header_len)?).then_some((objects, independent))
}

/// `ac4_presentation_v1_info`（`TS103190-2:v1.3.1:6.2.1.3`），含 `ac4_presentation_substream_info`。
fn write_presentation_v1_info(w: &mut BitWriter, layout: Layout) -> Result<()> {
    w.write_bool(true)?; // b_single_substream_group
    // presentation_version() = 1：b_tmp 依次为 1、0（`TS103190-1:v1.4.1:4.2.3.3`）。
    w.write_bool(true)?;
    w.write_bool(false)?;
    // md_compat（`TS103190-2:v1.3.1:6.3.2.2.3` 表 55）：M1 取 0；含对象的 presentation 不能取 0，M2 取 1。
    // 5.1 有 5 个 track（不计 mono_data 中置 b_lfe 的 LFE），超过 md_compat = 0 的 2 个，取 1。
    // M3 的核心 5 路，至多 15 个 A-JOC 对象，取 1（ADR-0008 第 2 条）。
    let md_compat = match layout {
        Layout::Mono => 0,
        Layout::Objects { .. } | Layout::FiveOne => 1,
        Layout::Ajoc { .. } => 1,
    };
    w.write_bits(md_compat, 3)?;
    w.write_bool(false)?; // b_presentation_id
    // frame_rate_multiply_info() 与 frame_rate_fractions_info() 在 frame_rate_index = 13 时没有位
    // （`TS103190-1:v1.4.1:4.2.3.4`、`TS103190-2:v1.3.1:6.2.1.4`）。
    write_emdf_info(w)?;
    w.write_bool(false)?; // b_presentation_filter
    w.write_bits(0, 3)?; // ac4_sgi_specifier()：group_index = 0
    w.write_bool(false)?; // b_pre_virtualized
    w.write_bool(false)?; // b_add_emdf_substreams
    // ac4_presentation_substream_info()（`TS103190-2:v1.3.1:6.2.1.12`）
    w.write_bool(false)?; // b_alternative
    w.write_bool(true)?; // b_pres_ndot
    write_substream_index(w, layout.presentation_index())?;
    Ok(())
}

/// `emdf_info`（`TS103190-1:v1.4.1:4.2.3.5`）。
fn write_emdf_info(w: &mut BitWriter) -> Result<()> {
    w.write_bits(0, 2)?; // emdf_version = 0（`TS103190-1:v1.4.1:4.3.3.6.1`）
    w.write_bits(0, 3)?; // key_id = 0，工程选择
    w.write_bool(false)?; // b_emdf_payloads_substream_info
    // emdf_reserved()（`TS103190-1:v1.4.1:4.2.14.15`，表 80 的语法框标作 emdf_protection()）：
    // primary = 1 使 n_skip_bytes = 1，secondary = 0，随后一个保留字节 0x00。
    // 旧版规范把 primary = 0 列为保留值，ADR-0003 第 3 条为兼容实测的参考播放器选择 1。
    w.write_bits(1, 2)?; // n_skip_bytes_length_primary
    w.write_bits(0, 2)?; // n_skip_bytes_length_secondary
    w.write_bits(0, 8)?; // reserved
    Ok(())
}

/// `ac4_substream_group_info`（`TS103190-2:v1.3.1:6.2.1.6`）。
///
/// M1 和 5.1 写 `ac4_substream_info_chan`（6.2.1.8）。M2 写 `oamd_substream_info`（6.2.1.13）和每个对象的
/// `ac4_substream_info_obj`（6.2.1.11）；这一分支没有 `sus_ver` 位，由 `ac4_substream_info_obj` 末尾置 1。
/// M3 不设 OAMD 子流，唯一子流写 `ac4_substream_info_ajoc`（6.2.1.9），OAMD 公共数据写在其中（ADR-0008 第 2 条）。
fn write_substream_group_info(w: &mut BitWriter, layout: Layout) -> Result<()> {
    w.write_bool(true)?; // b_substreams_present
    w.write_bool(false)?; // b_hsf_ext
    match layout {
        Layout::Mono | Layout::FiveOne => {
            w.write_bool(true)?; // b_single_substream
            w.write_bool(true)?; // b_channel_coded；bitstream_version = 2 时 sus_ver = 1，没有 sus_ver 位
            // channel_mode（`TS103190-2:v1.3.1:6.3.2.7.2` 表 56）：单声道 0b0，5.1 为 0b1110。
            // 两者都不需要 b_4_back_channels_present、top_channels_present 或 add_ch_base。
            if layout == Layout::FiveOne {
                w.write_bits(0b1110, 4)?;
            } else {
                w.write_bits(0, 1)?;
            }
            w.write_bool(false)?; // b_sf_multiplier，fs_index = 1 时出现
            w.write_bool(false)?; // b_bitrate_info
            w.write_bool(true)?; // b_audio_ndot，frame_rate_factor = 1
            write_substream_index(w, 0)?; // substream_index，b_substreams_present = 1 时出现
        }
        Layout::Objects {
            count: objects,
            oamd_ndot,
        } => {
            if objects == 1 {
                w.write_bool(true)?; // b_single_substream
            } else {
                w.write_bool(false)?; // b_single_substream
                let minus2 = u64::try_from(objects.saturating_sub(2)).unwrap_or(u64::MAX);
                w.write_bits(minus2, 2)?; // n_lf_substreams_minus2
            }
            w.write_bool(false)?; // b_channel_coded
            w.write_bool(true)?; // b_oamd_substream
            // oamd_substream_info()：OAMD 子流排在音频子流之后。
            w.write_bool(oamd_ndot)?;
            write_substream_index(w, layout.audio_substreams())?;
            for index in 0..objects {
                w.write_bool(false)?; // b_ajoc
                // ac4_substream_info_obj()：一个动态对象（表 60），无 LFE。
                w.write_bits(1, 3)?; // n_objects_code
                w.write_bool(true)?; // b_dynamic_objects
                w.write_bool(false)?; // b_lfe
                w.write_bool(false)?; // b_sf_multiplier，fs_index = 1 时出现
                w.write_bool(false)?; // b_bitrate_info
                w.write_bool(true)?; // b_audio_ndot，frame_rate_factor = 1
                write_substream_index(w, index)?;
            }
        }
        Layout::Ajoc {
            objects,
            independent,
        } => {
            w.write_bool(true)?; // b_single_substream
            w.write_bool(false)?; // b_channel_coded
            w.write_bool(false)?; // b_oamd_substream：OAMD 放在 A-JOC 一侧（表 7）
            w.write_bool(true)?; // b_ajoc
            // ac4_substream_info_ajoc()
            w.write_bool(false)?; // b_lfe
            w.write_bool(true)?; // b_static_dmx：n_fullband_dmx_signals = 5
            w.write_bool(true)?; // b_oamd_common_data_present
            write_oamd_common_data(w)?;
            let minus1 = objects.checked_sub(1).and_then(|n| u64::try_from(n).ok());
            w.write_bits(minus1.unwrap_or(u64::MAX), 4)?; // n_fullband_upmix_signals_minus1
            w.write_bool(true)?; // bed_dyn_obj_assignment()：b_dyn_objects_only
            w.write_bool(false)?; // b_sf_multiplier，fs_index = 1 时出现
            w.write_bool(false)?; // b_bitrate_info
            w.write_bool(independent)?; // b_audio_ndot，frame_rate_factor = 1
            write_substream_index(w, 0)?;
        }
    }
    w.write_bool(false)?; // b_content_type
    Ok(())
}

/// 2 位的 `substream_index`，取 3 时后接 `variable_bits(2)`（`TS103190-2:v1.3.1:6.2.1.8`–`TS103190-2:v1.3.1:6.2.1.13`）。
fn write_substream_index(w: &mut BitWriter, index: usize) -> Result<()> {
    let index = u64::try_from(index).unwrap_or(u64::MAX);
    match index.checked_sub(3) {
        None => w.write_bits(index, 2),
        Some(extension) => {
            w.write_bits(3, 2)?;
            w.write_variable_bits(extension, 2)
        }
    }
}

/// `substream_index_table`（`TS103190-1:v1.4.1:4.2.3.11`）。
///
/// 子流数为 0 时写作 `4 + variable_bits(2)`，所以 4 个子流写成 `00` 后接值为零的扩展。
/// M1 和 M2 都有 2 个以上子流，`b_size_present` 推定为 1，没有位。
fn write_substream_index_table(w: &mut BitWriter, substream_sizes: &[usize]) -> Result<()> {
    let count = u64::try_from(substream_sizes.len()).unwrap_or(u64::MAX);
    match count.checked_sub(4) {
        None => w.write_bits(count, 2)?,
        Some(extension) => {
            w.write_bits(0, 2)?;
            w.write_variable_bits(extension, 2)?;
        }
    }
    if count == 1 {
        w.write_bool(true)?; // b_size_present
    }
    for &size in substream_sizes {
        let (low, high) = split_length(size, 10);
        w.write_bool(high != 0)?; // b_more_bits 在 substream_size 之前
        w.write_bits(low, 10)?;
        if high != 0 {
            w.write_variable_bits(high, 2)?;
        }
    }
    Ok(())
}

/// 音频子流 `ac4_substream`（`TS103190-2:v1.3.1:6.2.2.2`）。
fn audio_substream(element: AudioElement<'_>, limit_bytes: usize) -> Result<Vec<u8>> {
    // audio_size 计入 audio_data 及其后的 fill_bits 和对齐位（`TS103190-1:v1.4.1:4.3.4.1`）。
    // audio_size 字段占 16 + 8k 位，audio_data 因此从字节边界开始，单独对齐后的字节数就是 audio_size。
    let mut audio = BitWriter::new(limit_bytes)?;
    match element {
        AudioElement::Mono(spectrum) => write_single_channel_element(&mut audio, spectrum)?,
        AudioElement::FiveOne(spectra) => write_five_x_channel_element(&mut audio, spectra)?,
        #[cfg(feature = "ajoc-tables")]
        AudioElement::Ajoc(content) => write_audio_data_ajoc(&mut audio, content)?,
    }
    audio.byte_align();
    let (low, high) = split_length(whole_bytes(&audio), 15);
    let mut substream = BitWriter::new(limit_bytes)?;
    substream.write_bits(low, 15)?; // audio_size_value
    substream.write_bool(high != 0)?; // b_more_bits
    if high != 0 {
        substream.write_variable_bits(high, 7)?;
    }
    substream.append(&audio)?;
    write_metadata(&mut substream)?;
    substream.byte_align();
    substream.finish()
}

/// `audio_data_chan(mono)` 的 `single_channel_element`（`TS103190-1:v1.4.1:4.2.6.1`）。
fn write_single_channel_element(w: &mut BitWriter, spectrum: &LongFrameSpectrum) -> Result<()> {
    w.write_bits(0, 1)?; // mono_codec_mode = SIMPLE；SIMPLE 没有 aspx_config()
    write_mono_data(w, spectrum)
}

/// `audio_data_chan(5.1)` 的 `5_X_channel_element(1, b_iframe)`（`TS103190-1:v1.4.1:4.2.6.6`，ADR-0005 第 3 条）。
/// `spectra` 依次是 L、R、C、LFE、Ls、Rs。
fn write_five_x_channel_element(
    w: &mut BitWriter,
    spectra: &[LongFrameSpectrum; FIVE_ONE_CHANNELS],
) -> Result<()> {
    let [left, right, centre, lfe, left_surround, right_surround] = spectra;
    // 5_X_codec_mode = SIMPLE（`TS103190-1:v1.4.1:4.3.5.6` 表 97）；SIMPLE 没有 aspx_config()，I 帧与否不改变元素内容。
    w.write_bits(0, 3)?;
    // b_has_lfe = 1：LFE 的 mono_data(1)，spec_frontend 隐含为 ASF（`TS103190-1:v1.4.1:4.2.6.2` 表 21）。
    write_sf_info_lfe(w, lfe)?;
    write_sf_data(w, lfe)?;
    write_five_fullband_channels(w, [left, right, centre, left_surround, right_surround])
}

/// `audio_data_ajoc(N, 1, 5, 0, b_iframe)`（`TS103190-2:v1.3.1:6.2.3.4`），取值见 ADR-0008 第 3 条。
#[cfg(feature = "ajoc-tables")]
fn write_audio_data_ajoc(w: &mut BitWriter, content: AjocContent<'_>) -> Result<()> {
    let [left, right, centre, left_surround, right_surround] = content.core;
    // audio_data_chan(5.0)：b_has_lfe = 0 的 5_X_channel_element。SIMPLE 没有 aspx_config()，与 b_iframe 无关。
    w.write_bits(0, 3)?; // 5_X_codec_mode = SIMPLE
    write_five_fullband_channels(w, [left, right, centre, left_surround, right_surround])?;
    // ajoc(5, N)（6.2.5.1）：ajoc_ctrl_info() 与 ajoc_data()。
    w.write_bits(0, 3)?; // ajoc_num_decorr
    for _ in content.dry {
        w.write_bool(true)?; // ajoc_object_present
    }
    // ajoc_data_point_info()：一个数据点，从时隙 0 起一步切换。
    w.write_bits(1, 2)?; // ajoc_num_dpoints
    w.write_bits(0, 5)?; // ajoc_start_pos
    w.write_bits(0, 6)?; // ajoc_ramp_len_minus1
    for _ in content.dry {
        w.write_bits(0, 3)?; // ajoc_num_bands_code：23 个参数带
        w.write_bool(false)?; // ajoc_quant_select：细量化
        w.write_bool(false)?; // ajoc_sparse_select
    }
    w.write_bool(true)?; // ajoc_b_nodt：唯一的数据点只用频率差分（b_dfonly）
    for row in content.dry {
        for values in row {
            write_ajoc_huff_data(
                w,
                AjocMatrix::Dry,
                AjocQuantization::Fine,
                values,
                AjocDiffCoding::ImplicitFrequency,
            )?;
        }
    }
    // ajoc_dmx_de_data(5, N)（6.2.3.5）：没有对话对象，不写对话下混系数。
    w.write_bool(true)?; // b_dmx_de_cfg
    w.write_bool(false)?; // b_keep_dmx_de_coeffs
    w.write_bits(0, 2)?; // de_max_gain
    for _ in content.dry {
        w.write_bool(false)?; // de_main_dlg_flag
    }
    w.write_bool(true)?; // b_umx_timing
    write_timing_data(w, content.oamd)?;
    // oamd_dyndata_single(N, …, b_iframe, b_alternative = 0, …)（6.2.8.3）。
    write_object_major_dyndata(w, content.oamd, ObjectTrim::Disabled)
}

/// 5.X SIMPLE 的五路全带信号，按 L、R、C、Ls、Rs 接收，按表 180 的元素顺序写出。
fn write_five_fullband_channels(
    w: &mut BitWriter,
    channels: [&LongFrameSpectrum; 5],
) -> Result<()> {
    let [left, right, centre, left_surround, right_surround] = channels;
    w.write_bits(0, 2)?; // coding_config = 0
    // 2ch_mode = 0：两个 two_channel_data 依次载 [L, R] 和 [Ls, Rs]，mono_data 载 C
    // （`TS103190-1:v1.4.1:5.3.4.3.1` 表 180）。
    w.write_bits(0, 1)?;
    for (first, second) in [(left, right), (left_surround, right_surround)] {
        // two_channel_data()（`TS103190-1:v1.4.1:4.2.6.7` 表 26）：不做 MDCT 立体声处理时 ASF 前端由语法指定，
        // 两个声道依次写 sf_info，再依次写 sf_data。
        w.write_bool(false)?; // b_enable_mdct_stereo_proc
        write_sf_info(w, first)?;
        write_sf_info(w, second)?;
        write_sf_data(w, first)?;
        write_sf_data(w, second)?;
    }
    write_mono_data(w, centre)
}

/// `mono_data(0)`（`TS103190-1:v1.4.1:4.2.6.2`）：一位 `spec_frontend`，再写 `sf_info` 和 `sf_data`。
fn write_mono_data(w: &mut BitWriter, spectrum: &LongFrameSpectrum) -> Result<()> {
    w.write_bits(0, 1)?; // spec_frontend = ASF
    write_sf_info(w, spectrum)?;
    write_sf_data(w, spectrum)
}

/// `sf_info(ASF, 0, 0)`（`TS103190-1:v1.4.1:4.2.7.1`）：`asf_transform_info()` 与 `asf_psy_info()`。
fn write_sf_info(w: &mut BitWriter, spectrum: &LongFrameSpectrum) -> Result<()> {
    w.write_bool(true)?; // b_long_frame，frame_len_base = 2048 ≥ 1536
    w.write_bits(u64::from(spectrum.max_sfb), 6) // max_sfb[0]，n_msfb_bits = 6（表 106）。长帧没有分组位
}

/// `sf_info_lfe()`（`TS103190-1:v1.4.1:4.2.7.2`）：固定长帧，`max_sfb[0]` 占 `n_msfbl_bits = 3` 位（表 106）。
fn write_sf_info_lfe(w: &mut BitWriter, spectrum: &LongFrameSpectrum) -> Result<()> {
    w.write_bits(u64::from(spectrum.max_sfb), 3)
}

/// `sf_data(ASF)`（`TS103190-1:v1.4.1:4.2.7.3`）。max_sfb = 0 时前两段没有位。
fn write_sf_data(w: &mut BitWriter, spectrum: &LongFrameSpectrum) -> Result<()> {
    w.append(&spectrum.sections_and_lines)?; // asf_section_data() 与 asf_spectral_data()
    w.write_bits(u64::from(spectrum.reference_scale_factor), 8)?; // asf_scalefac_data()
    w.append(&spectrum.scale_factor_deltas)?;
    w.write_bool(false) // asf_snf_data()：b_snf_data_exists
}

/// 音频子流的 `metadata`（`TS103190-2:v1.3.1:6.2.7.1`），`sus_ver = 1`、`b_alternative = 0`、`b_ajoc = 0`。
fn write_metadata(w: &mut BitWriter) -> Result<()> {
    w.write_bool(false)?; // basic_metadata()：b_more_basic_metadata
    w.write_bool(false)?; // extended_metadata()：b_dialog
    w.write_bool(false)?; // b_channels_classifier
    w.write_bool(false)?; // b_event_probability
    // tools_metadata_size 是 DRC 与 DE 元数据的位数（`TS103190-1:v1.4.1:4.3.12.1.1`）。
    // sus_ver = 1 时这里没有 drc_frame()，只剩 dialog_enhancement()。
    let mut tools = BitWriter::new(1)?;
    tools.write_bool(false)?; // dialog_enhancement()：b_de_data_present
    let (low, high) = split_length(tools.bit_len(), 7);
    w.write_bits(low, 7)?; // tools_metadata_size_value
    w.write_bool(high != 0)?; // b_more_bits
    if high != 0 {
        w.write_variable_bits(high, 3)?;
    }
    w.append(&tools)?;
    w.write_bool(false)?; // b_emdf_payloads_substream
    Ok(())
}

/// `ac4_presentation_substream`（`TS103190-2:v1.3.1:6.2.2.3`），`b_alternative = 0`。
fn presentation_substream(layout: Layout, limit_bytes: usize) -> Result<Vec<u8>> {
    let mut w = BitWriter::new(limit_bytes)?;
    w.write_bool(false)?; // b_additional_data
    w.write_bits(DIALNORM_BITS, 7)?;
    w.write_bool(false)?; // b_further_loudness_info
    // drc_metadata_size 是 drc_frame() 的位数（`TS103190-2:v1.3.1:6.3.3.1.19`）。
    let mut drc = BitWriter::new(1)?;
    drc.write_bool(false)?; // drc_frame()：b_drc_present
    let (low, high) = split_length(drc.bit_len(), 5);
    w.write_bits(low, 5)?; // drc_metadata_size_value
    w.write_bool(high != 0)?; // b_more_bits
    if high != 0 {
        w.write_variable_bits(high, 3)?;
    }
    w.append(&drc)?;
    // n_substream_groups = 1，没有组增益。
    w.write_bool(false)?; // b_associated
    // M1 的 pres_ch_mode = 0、pres_ch_mode_core = −1，custom_dmx_data() 和 loud_corr() 都没有位
    // （`TS103190-2:v1.3.1:6.2.9.1`、`TS103190-2:v1.3.1:6.2.9.2`）。
    // M2 的两者都是 −1（`TS103190-2:v1.3.1:6.3.3.1.27`、`TS103190-2:v1.3.1:6.3.3.1.28`）：custom_dmx_data() 仍没有位，
    // loud_corr() 因 b_objects = 1 只写 b_obj_loud_corr。
    // 5.1 的 pres_ch_mode = 4、pres_ch_mode_core = −1（表 71 的其他情形，ADR-0005 第 5 条）：custom_dmx_data() 中
    // bs_ch_config = −1，只因 pres_ch_mode ≥ 3 写 b_stereo_dmx_coeff；loud_corr() 中 b_objects = 0，
    // 只因 pres_ch_mode > 1 写两个下混响度补偿标志。
    // M3 的 pres_ch_mode = −1、pres_ch_mode_core = 3（伪代码 25、26）：custom_dmx_data() 因核心写 b_stereo_dmx_coeff，
    // loud_corr() 写 b_obj_loud_corr 后再为核心写两个 b_loud_comp（ADR-0008 第 2 条）。
    match layout {
        Layout::Mono => {}
        Layout::Objects { .. } => w.write_bool(false)?, // b_obj_loud_corr
        Layout::FiveOne => {
            w.write_bool(false)?; // b_stereo_dmx_coeff
            w.write_bool(false)?; // b_loro_loud_comp
            w.write_bool(false)?; // b_ltrt_loud_comp
        }
        Layout::Ajoc { .. } => {
            w.write_bool(false)?; // b_stereo_dmx_coeff
            w.write_bool(false)?; // b_obj_loud_corr
            w.write_bool(false)?; // b_loud_comp：loud_corr_core_5_X
            w.write_bool(false)?; // b_loud_comp：loud_corr_core_loro 与 loud_corr_core_ltrt
        }
    }
    w.byte_align();
    w.finish()
}

/// 把长度拆成基本字段和 `variable_bits` 扩展：`length = low + (high << base_bits)`。
fn split_length(length: usize, base_bits: u32) -> (u64, u64) {
    let length = u64::try_from(length).unwrap_or(u64::MAX);
    let mask = u64::MAX
        .checked_shr(64_u32.saturating_sub(base_bits))
        .unwrap_or(0);
    (length & mask, length.checked_shr(base_bits).unwrap_or(0))
}

/// 已对齐写入器的字节数。
fn whole_bytes(w: &BitWriter) -> usize {
    w.bit_len().checked_div(8).unwrap_or(0)
}

#[cfg(all(test, feature = "spec-tables", feature = "ajoc-tables"))]
mod ajoc_controls;

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// 把十六进制文本解码成字节，忽略空白。只用于测试向量。
    pub(crate) fn hex(text: &str) -> Vec<u8> {
        let digits: Vec<u8> = text
            .bytes()
            .filter(|byte| !byte.is_ascii_whitespace())
            .map(|byte| {
                char::from(byte)
                    .to_digit(16)
                    .and_then(|digit| u8::try_from(digit).ok())
                    .expect("应为十六进制数字")
            })
            .collect();
        digits
            .chunks(2)
            .map(|pair| match pair {
                [high, low] => high
                    .checked_mul(16)
                    .and_then(|value| value.checked_add(*low))
                    .expect("两个十六进制数字不溢出"),
                _ => panic!("十六进制数字个数应为偶数"),
            })
            .collect()
    }

    /// `sequence_counter = 0`、`reference_scale_factor = 100` 的全零谱帧，即 ADR-0003 互操作记录中正例的首帧。
    const SILENT_RAW_FRAME: &str = "80077300080002d888038030 00062032000020 7c0400";

    fn silent_frame(sequence_counter: u16) -> Vec<u8> {
        let counter = SequenceCounter::new(sequence_counter).expect("计数应在 0..=1020 内");
        write_raw_frame(counter, &LongFrameSpectrum::zero(100), 64).expect("全零谱帧应放得下")
    }

    #[test]
    fn sequence_counter_wraps_from_1020_to_1() {
        assert_eq!(SequenceCounter::FIRST.next().value(), 1);
        let last = SequenceCounter::new(1019).expect("1019 合法");
        assert_eq!(last.next().value(), 1020);
        assert_eq!(last.next().next().value(), 1);
        assert_eq!(
            SequenceCounter::new(1021),
            Err(Error::SequenceCounterOutOfRange { value: 1021 })
        );
    }

    #[test]
    fn silent_frame_matches_the_field_layout() {
        // TOC 12 字节、音频子流 7 字节、presentation 子流 3 字节。
        assert_eq!(silent_frame(0), hex(SILENT_RAW_FRAME));
    }

    #[test]
    fn sequence_counter_only_changes_the_first_two_bytes() {
        let first = silent_frame(0);
        let last = silent_frame(SequenceCounter::MAX);
        // 1020 = 0b11_1111_1100：bitstream_version 10 后接这 10 位。
        assert_eq!(last.get(..2), Some([0xBF, 0xC7].as_slice()));
        assert_eq!(first.get(2..), last.get(2..));
    }

    #[test]
    fn reference_scale_factor_only_changes_its_own_field() {
        // 音频子流从帧内第 12 字节开始，前 2 字节是 audio_size。audio_data 依次是 mono_codec_mode、
        // spec_frontend、b_long_frame 各 1 位、max_sfb 6 位，所以 reference_scale_factor 占第 15 字节的低 7 位
        // 和第 16 字节的最高位。取 255 时这两个字节分别为 0111_1111 和 1000_0000（其后是 b_snf_data_exists 和对齐位）。
        let mut expected = hex(SILENT_RAW_FRAME);
        for (index, byte) in [(15, 0x7F), (16, 0x80)] {
            *expected.get_mut(index).expect("帧长 22 字节") = byte;
        }
        let frame = write_raw_frame(SequenceCounter::FIRST, &LongFrameSpectrum::zero(255), 64)
            .expect("应放得下");
        assert_eq!(frame, expected);
    }

    #[test]
    fn frame_limit_is_enforced() {
        let spectrum = LongFrameSpectrum::zero(100);
        assert!(write_raw_frame(SequenceCounter::FIRST, &spectrum, 22).is_ok());
        assert!(matches!(
            write_raw_frame(SequenceCounter::FIRST, &spectrum, 21),
            Err(Error::CapacityExceeded { .. })
        ));
    }

    mod objects {
        use super::*;
        use crate::oamd::tests::{at, props};
        use crate::oamd::{OamdBlock, ObjectGain};

        fn one_block(objects: Vec<crate::oamd::ObjectProperties>) -> OamdFrame {
            OamdFrame::new(0, vec![OamdBlock::new(0, 0, objects).expect("块合法")]).expect("帧合法")
        }

        /// 以下字节取自测试外按语法表独立编写的 Python 位级原型；原型同时复现了上面的 M1 正例。
        #[test]
        fn single_object_frame_matches_the_prototype() {
            let oamd = one_block(vec![props(ObjectGain::UNITY, at(15, 0, 0))]);
            let frame = write_object_frame(
                SequenceCounter::FIRST,
                &[LongFrameSpectrum::zero(100)],
                &oamd,
                64,
            )
            .expect("应放得下");
            // TOC 14 字节、音频子流 7 字节、OAMD 子流 5 字节、presentation 子流 3 字节。
            let expected = hex("80077310080003568c4601c02803 00062032000020 c88027810c 7c0400");
            assert_eq!(frame, expected);
            // 音频子流与 M1 的逐字节相同；b_obj_loud_corr = 0 落在 presentation 子流原有的对齐位里。
            let m1 = hex(SILENT_RAW_FRAME);
            assert_eq!(frame.get(14..21), m1.get(12..19));
            assert_eq!(frame.get(26..), m1.get(19..));
        }

        #[test]
        fn two_object_frame_matches_the_prototype() {
            let first = props(ObjectGain::UNITY, at(0, 0, 0));
            let second = props(ObjectGain::SILENT, at(62, 0, 0));
            let oamd = OamdFrame::new(
                0,
                vec![
                    OamdBlock::new(0, 0, vec![first, second]).expect("块合法"),
                    OamdBlock::new(16, 512, vec![second, first]).expect("块合法"),
                ],
            )
            .expect("帧合法");
            let spectra = [LongFrameSpectrum::zero(100), LongFrameSpectrum::zero(100)];
            let frame =
                write_object_frame(SequenceCounter::FIRST, &spectra, &oamd, 128).expect("应放得下");
            let expected = hex(concat!(
                "800773100800038838620c5000380702000c",
                "00062032000020",
                "00062032000020",
                "c90020a0010c10f808617c043100010c",
                "7c0400",
            ));
            assert_eq!(frame, expected);
        }

        /// 双对象时 presentation 子流的序号 3 和子流总数 4 都要用 `variable_bits(2)` 扩展（ADR-0004 第 2 条）。
        #[test]
        fn index_three_and_four_substreams_use_the_extension() {
            let mut index = BitWriter::new(1).expect("上限合法");
            write_substream_index(&mut index, 3).expect("放得下");
            assert_eq!(index.bit_string(), "11000");
            let mut small = BitWriter::new(1).expect("上限合法");
            write_substream_index(&mut small, 2).expect("放得下");
            assert_eq!(small.bit_string(), "10");
            let mut table = BitWriter::new(16).expect("上限合法");
            write_substream_index_table(&mut table, &[1, 1, 1, 1]).expect("放得下");
            let bits = table.bit_string();
            assert_eq!(bits.get(..5), Some("00000"));
            // 每个子流：b_more_bits = 0 和 10 位长度 1。
            assert_eq!(bits.get(5..), Some("00000000001".repeat(4).as_str()));
        }

        #[test]
        fn sequence_counter_and_toc_match_m1_outside_the_object_fields() {
            let oamd = one_block(vec![props(ObjectGain::UNITY, at(15, 0, 0))]);
            let m2 = write_object_frame(
                SequenceCounter::new(SequenceCounter::MAX).expect("合法"),
                &[LongFrameSpectrum::zero(100)],
                &oamd,
                64,
            )
            .expect("应放得下");
            let m1 = silent_frame(SequenceCounter::MAX);
            // 前 3 字节只含 bitstream_version、sequence_counter 和帧率等字段，第 4 字节起才有 md_compat。
            assert_eq!(m2.get(..3), m1.get(..3));
        }

        #[test]
        fn object_counts_are_checked() {
            let one = one_block(vec![props(ObjectGain::UNITY, at(0, 0, 0))]);
            let spectrum = LongFrameSpectrum::zero(100);
            assert_eq!(
                write_object_frame(SequenceCounter::FIRST, &[], &one, 64),
                Err(Error::UnsupportedObjectCount { objects: 0, max: 2 })
            );
            let three = [spectrum.clone(), spectrum.clone(), spectrum.clone()];
            assert_eq!(
                write_object_frame(SequenceCounter::FIRST, &three, &one, 64),
                Err(Error::UnsupportedObjectCount { objects: 3, max: 2 })
            );
            assert_eq!(
                write_object_frame(
                    SequenceCounter::FIRST,
                    &[spectrum.clone(), spectrum],
                    &one,
                    64
                ),
                Err(Error::ObjectSubstreamMismatch {
                    substreams: 2,
                    oamd_objects: 1
                })
            );
        }

        #[test]
        fn object_frame_limit_is_enforced() {
            let oamd = one_block(vec![props(ObjectGain::UNITY, at(15, 0, 0))]);
            let spectra = [LongFrameSpectrum::zero(100)];
            assert!(write_object_frame(SequenceCounter::FIRST, &spectra, &oamd, 29).is_ok());
            assert!(matches!(
                write_object_frame(SequenceCounter::FIRST, &spectra, &oamd, 28),
                Err(Error::CapacityExceeded { .. })
            ));
        }

        /// ADR-0004 的 DRP 分界：四个子流合计 8192 字节时可解，8193 字节时两个对象都丢失。
        /// 两路音频子流不变，只把第二个对象的增益从 0 dB 改为 −1 dB，OAMD 子流随之多 1 字节。
        #[test]
        fn object_payload_limit_counts_all_four_substreams_and_excludes_toc() {
            let left = props(ObjectGain::UNITY, at(0, 0, 0));
            let oamd_with = |gain| one_block(vec![left, props(gain, at(62, 0, 0))]);
            let unity = oamd_with(ObjectGain::UNITY);
            let quieter = oamd_with(ObjectGain::from_db(-1).expect("增益合法"));
            let oamd_bytes =
                |oamd: &OamdFrame| write_oamd_substream(oamd, 64).expect("放得下").len();
            assert_eq!((oamd_bytes(&unity), oamd_bytes(&quieter)), (8, 9));

            // 全零谱的音频子流各 7 字节，presentation 子流 3 字节，四个子流共 25 字节。
            // 在第一个对象的合成谱中加入 8167 个整字节，使合计为 8192。
            let extra = 8167;
            let mut sections = BitWriter::new(extra).expect("上限合法");
            sections.write_bytes(&vec![0; extra]).expect("放得下");
            let spectra = [
                LongFrameSpectrum::from_coded(1, 100, sections, BitWriter::empty()),
                LongFrameSpectrum::zero(100),
            ];
            let frame = write_object_frame(SequenceCounter::FIRST, &spectra, &unity, 16_384)
                .expect("8192 字节载荷应能编码");
            assert_eq!(frame.len(), 8211); // 含 19 字节 TOC
            assert_eq!(
                write_object_frame(SequenceCounter::FIRST, &spectra, &quieter, 16_384),
                Err(Error::SubstreamPayloadTooLarge {
                    bytes: 8193,
                    limit_bytes: 8192,
                })
            );
        }
    }

    mod five_one {
        use super::*;

        /// 合成谱：两段位串原样拷入，只用来检查写帧器拷贝各段的位置和 `max_sfb` 的位宽，不是可解码的谱数据。
        fn synthetic(
            max_sfb: u8,
            reference: u8,
            sections: &str,
            deltas: &str,
        ) -> LongFrameSpectrum {
            let bits = |text: &str| {
                let mut w = BitWriter::new(8).expect("上限合法");
                for bit in text.bytes() {
                    w.write_bool(bit == b'1').expect("放得下");
                }
                w
            };
            LongFrameSpectrum::from_coded(max_sfb, reference, bits(sections), bits(deltas))
        }

        /// L、R、C、LFE、Ls、Rs 各用不同的 `reference_scale_factor`，从字节里能看出声道顺序。
        fn ordered_zero_spectra() -> [LongFrameSpectrum; FIVE_ONE_CHANNELS] {
            [101, 102, 103, 104, 105, 106].map(LongFrameSpectrum::zero)
        }

        /// 以下字节取自测试外按语法表独立编写的 Python 位级原型，原型同时复现了 M1 正例帧和 M1 的 `dac4`。
        #[test]
        fn zero_spectra_follow_the_element_order() {
            let frame = write_five_one_frame(SequenceCounter::FIRST, &ordered_zero_spectra(), 64)
                .expect("应放得下");
            // TOC 12 字节、音频子流 17 字节、presentation 子流 3 字节。presentation 子流多出的三位落在原有的对齐位里。
            let expected =
                hex("80077310080002df11011006 001a01a01020329988101a4d4406700020 7c0400");
            assert_eq!(frame, expected);
            assert_eq!(frame.get(29..), hex(SILENT_RAW_FRAME).get(19..));
        }

        #[test]
        fn synthetic_spectra_match_the_prototype() {
            let zero = LongFrameSpectrum::zero(100);
            let spectra = [
                synthetic(3, 80, "111", "1"),
                zero.clone(),
                synthetic(5, 90, "1011001110", "0110"),
                synthetic(7, 120, "110100", "01"),
                zero.clone(),
                zero,
            ];
            let counter = SequenceCounter::new(SequenceCounter::MAX).expect("合法");
            let frame = write_five_one_frame(counter, &spectra, 64).expect("应放得下");
            let expected =
                hex("bfc77310080002df1101400600201f478410e0750990810190c845b3969800207c0400");
            assert_eq!(frame, expected);
        }

        /// 同一合成谱在 M1 中写成 `single_channel_element`，与原型一致。5.1 的 C 声道多了前面的元素，
        /// 但 `spec_frontend` 和其后的位相同。
        #[test]
        fn m1_frame_with_a_nonzero_spectrum_matches_the_prototype() {
            let spectrum = synthetic(5, 90, "1011001110", "0110");
            let frame = write_raw_frame(SequenceCounter::FIRST, &spectrum, 64).expect("应放得下");
            assert_eq!(frame, hex("80077300080002d888040030000822d9cb4c00207c0400"));
        }

        #[test]
        fn lfe_bands_are_limited_to_seven() {
            let mut spectra = ordered_zero_spectra();
            let [_, _, _, lfe, _, _] = &mut spectra;
            *lfe = synthetic(7, 100, "", "");
            assert!(write_five_one_frame(SequenceCounter::FIRST, &spectra, 64).is_ok());
            let [_, _, _, lfe, _, _] = &mut spectra;
            *lfe = synthetic(8, 100, "", "");
            assert_eq!(
                write_five_one_frame(SequenceCounter::FIRST, &spectra, 64),
                Err(Error::LfeBandsOutOfRange { max_sfb: 8 })
            );
        }

        #[test]
        fn five_one_frame_limit_is_enforced() {
            let spectra = ordered_zero_spectra();
            assert!(write_five_one_frame(SequenceCounter::FIRST, &spectra, 32).is_ok());
            assert!(matches!(
                write_five_one_frame(SequenceCounter::FIRST, &spectra, 31),
                Err(Error::CapacityExceeded { .. })
            ));
        }

        #[test]
        fn five_one_payload_limit_counts_both_substreams_and_excludes_toc() {
            // 全零谱的两个子流共 20 字节。在一个声道的合成谱中加入整字节，单独改变载荷长度。
            let frame_with_extra_bytes = |count| {
                let mut spectra = ordered_zero_spectra();
                let [left, ..] = &mut spectra;
                let mut sections = BitWriter::new(count)?;
                sections.write_bytes(&vec![0; count])?;
                *left = LongFrameSpectrum::from_coded(1, 100, sections, BitWriter::empty());
                write_five_one_frame(SequenceCounter::FIRST, &spectra, 16_384)
            };
            let frame = frame_with_extra_bytes(8172).expect("8192 字节载荷应能编码");
            assert_eq!(frame.len(), 8205); // 含 13 字节 TOC
            assert_eq!(
                frame_with_extra_bytes(8173),
                Err(Error::FiveOnePayloadTooLarge {
                    bytes: 8193,
                    limit_bytes: 8192,
                })
            );
        }
    }

    #[cfg(feature = "ajoc-tables")]
    mod ajoc {
        use super::*;
        use crate::oamd::tests::{at, props};
        use crate::oamd::{OamdBlock, ObjectGain};

        fn zero_core() -> [LongFrameSpectrum; AJOC_CORE_CHANNELS] {
            [101, 102, 103, 104, 105].map(LongFrameSpectrum::zero)
        }

        fn zero_rows(objects: usize) -> Vec<AjocDryRow> {
            vec![[[50; AJOC_PARAMETER_BANDS]; AJOC_CORE_CHANNELS]; objects]
        }

        fn oamd(sample_offset: u8, objects: usize) -> OamdFrame {
            let centre = props(ObjectGain::UNITY, at(31, 0, 0));
            OamdFrame::new(
                sample_offset,
                vec![OamdBlock::new(0, 0, vec![centre; objects]).expect("块合法")],
            )
            .expect("帧合法")
        }

        #[test]
        fn object_counts_and_rows_are_checked() {
            let write = |objects: usize, rows: usize| {
                write_ajoc_frame(
                    SequenceCounter::FIRST,
                    &zero_core(),
                    &zero_rows(rows),
                    &oamd(0, objects),
                    16_384,
                )
            };
            assert!(write(1, 1).is_ok());
            assert!(write(15, 15).is_ok());
            for objects in [0, 16] {
                assert_eq!(
                    write(objects.max(1), objects),
                    Err(Error::UnsupportedObjectCount { objects, max: 15 })
                );
            }
            assert_eq!(
                write(2, 3),
                Err(Error::AjocObjectMismatch {
                    parameter_rows: 3,
                    oamd_objects: 2
                })
            );
        }

        /// OAMD 需要前值时写作依赖帧：`b_iframe_global` 和 `b_audio_ndot` 都为 0，第 0 块写出差分标志。
        #[test]
        fn dependent_frames_need_a_previous_frame() {
            let dependent = oamd(1, 2);
            assert_eq!(
                write_ajoc_frame(
                    SequenceCounter::FIRST,
                    &zero_core(),
                    &zero_rows(2),
                    &dependent,
                    256
                ),
                Err(Error::FirstFrameNeedsPreroll)
            );
            let counter = SequenceCounter::new(1).expect("合法");
            let frame = write_ajoc_frame(counter, &zero_core(), &zero_rows(2), &dependent, 256)
                .expect("非首帧可以依赖前帧");
            let independent =
                write_ajoc_frame(counter, &zero_core(), &zero_rows(2), &oamd(0, 2), 256)
                    .expect("应放得下");
            assert_eq!(toc_sync_flag(&frame), Some(false));
            assert_eq!(toc_sync_flag(&independent), Some(true));
            // 两个对象的第 0 块各多 3 个标志位，定时数据的 sample_offset 另多 6 位。
            assert!(frame.len() > independent.len());
        }

        #[test]
        fn dry_indices_above_100_are_rejected() {
            let mut rows = zero_rows(1);
            if let Some(value) = rows
                .get_mut(0)
                .and_then(|row| row.get_mut(4))
                .and_then(|column| column.get_mut(22))
            {
                *value = 101;
            }
            assert_eq!(
                write_ajoc_frame(
                    SequenceCounter::FIRST,
                    &zero_core(),
                    &rows,
                    &oamd(0, 1),
                    256
                ),
                Err(Error::AjocIndexOutOfRange {
                    band: 22,
                    index: 101,
                    levels: 101
                })
            );
        }

        /// 两个子流合计 8192 字节时可写，8193 字节时在写帧前报错。在 L 声道的合成谱中加入整字节，单独改变载荷长度。
        #[test]
        fn ajoc_payload_limit_counts_both_substreams() {
            let rows = zero_rows(1);
            let metadata = oamd(0, 1);
            let core_with = |count: usize| {
                let mut core = zero_core();
                let mut sections = BitWriter::new(count.max(1)).expect("上限合法");
                sections.write_bytes(&vec![0; count]).expect("放得下");
                let [left, ..] = &mut core;
                *left = LongFrameSpectrum::from_coded(1, 100, sections, BitWriter::empty());
                core
            };
            let core = core_with(0);
            let content = AjocContent {
                core: &core,
                dry: &rows,
                oamd: &metadata,
            };
            let layout = Layout::Ajoc {
                objects: 1,
                independent: true,
            };
            let base = audio_substream(AudioElement::Ajoc(content), 1024)
                .expect("放得下")
                .len()
                + presentation_substream(layout, 64).expect("放得下").len();
            let extra = 8192 - base;
            let write = |count| {
                write_ajoc_frame(
                    SequenceCounter::FIRST,
                    &core_with(count),
                    &rows,
                    &metadata,
                    16_384,
                )
            };
            assert!(write(extra).is_ok(), "8192 字节载荷应能编码");
            assert_eq!(
                write(extra + 1),
                Err(Error::SubstreamPayloadTooLarge {
                    bytes: 8193,
                    limit_bytes: 8192
                })
            );
        }
    }

    #[test]
    fn ajoc_toc_reads_short_and_extended_substream_sizes() {
        for audio_size in [64, 1023, 1024, 4095, 4096, 8189] {
            let mut toc = BitWriter::new(64).unwrap();
            let counter = SequenceCounter::new(1020).unwrap();
            write_toc(
                &mut toc,
                counter,
                Layout::Ajoc {
                    objects: 15,
                    independent: false,
                },
                &[audio_size, 3],
            )
            .unwrap();
            let mut raw = toc.finish().unwrap();
            raw.resize(raw.len().saturating_add(audio_size).saturating_add(3), 0);
            assert_eq!(ajoc_sample_info(&raw), Some((15, false)));
            raw.push(0);
            assert_eq!(ajoc_sample_info(&raw), None);
        }
    }

    #[test]
    fn split_length_covers_the_extension_boundary() {
        assert_eq!(split_length(1023, 10), (1023, 0));
        assert_eq!(split_length(1024, 10), (0, 1));
        assert_eq!(split_length(32_767, 15), (32_767, 0));
        assert_eq!(split_length(32_768, 15), (0, 1));
    }
}
