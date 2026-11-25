//! M1 配置的 `raw_ac4_frame` 写出。
//!
//! 字段取值逐项来自 ADR-0003 第 2–6 条：bitstream_version 2，单 presentation，一个声道式子流组，单声道 SIMPLE，
//! 每帧都是 I 帧。每帧有两个子流：子流 0 是音频子流，子流 1 是 presentation 子流。
//! 只写当前语法分支实际传输的字段，不提供开启其他工具的接口。
//!
//! 谱数据由 [`LongFrameSpectrum`] 给出，其中已是编码好的位，写帧时不查码表。
//!
//! 长度字段由子结构的实际长度得出：`audio_size` 和 `substream_size` 以字节计，`tools_metadata_size` 和
//! `drc_metadata_size` 以位计。各段先写进单独的 [`BitWriter`]，量出长度再拼接。出错时整帧作废。

use crate::bits::BitWriter;
use crate::error::{Error, Result};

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
/// 音频子流在 `substream_index_table` 中的序号。
const AUDIO_SUBSTREAM_INDEX: u64 = 0;
/// presentation 子流在 `substream_index_table` 中的序号。
const PRESENTATION_SUBSTREAM_INDEX: u64 = 1;
/// 每帧的子流数。
const SUBSTREAM_COUNT: u64 = 2;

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
    #[cfg(feature = "spec-tables")]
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
    let audio = audio_substream(spectrum, limit_bytes)?;
    let presentation = presentation_substream(limit_bytes)?;
    let mut frame = BitWriter::new(limit_bytes)?;
    write_toc(
        &mut frame,
        sequence_counter,
        [audio.len(), presentation.len()],
    )?;
    frame.write_bytes(&audio)?;
    frame.write_bytes(&presentation)?;
    frame.finish()
}

/// `ac4_toc`（`TS103190-2:v1.3.1:6.2.1.1`），结尾已字节对齐。
fn write_toc(
    w: &mut BitWriter,
    sequence_counter: SequenceCounter,
    substream_sizes: [usize; 2],
) -> Result<()> {
    w.write_bits(BITSTREAM_VERSION, 2)?;
    w.write_bits(u64::from(sequence_counter.value()), 10)?;
    w.write_bool(false)?; // b_wait_frames
    w.write_bits(FS_INDEX, 1)?;
    w.write_bits(FRAME_RATE_INDEX, 4)?;
    w.write_bool(true)?; // b_iframe_global
    w.write_bool(true)?; // b_single_presentation
    w.write_bool(false)?; // b_payload_base
    w.write_bool(false)?; // b_program_id，bitstream_version > 1 时出现
    write_presentation_v1_info(w)?;
    // total_n_substream_groups = 1（`TS103190-2:v1.3.1:6.3.2.1.8`）。
    write_substream_group_info(w)?;
    write_substream_index_table(w, substream_sizes)?;
    w.byte_align();
    Ok(())
}

/// `ac4_presentation_v1_info`（`TS103190-2:v1.3.1:6.2.1.3`），含 `ac4_presentation_substream_info`。
fn write_presentation_v1_info(w: &mut BitWriter) -> Result<()> {
    w.write_bool(true)?; // b_single_substream_group
    // presentation_version() = 1：b_tmp 依次为 1、0（`TS103190-1:v1.4.1:4.2.3.3`）。
    w.write_bool(true)?;
    w.write_bool(false)?;
    w.write_bits(0, 3)?; // md_compat = 0（`TS103190-2:v1.3.1:6.3.2.2.3` 表 55）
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
    w.write_bits(PRESENTATION_SUBSTREAM_INDEX, 2)?;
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

/// `ac4_substream_group_info`（`TS103190-2:v1.3.1:6.2.1.6`），含 `ac4_substream_info_chan`（6.2.1.8）。
fn write_substream_group_info(w: &mut BitWriter) -> Result<()> {
    w.write_bool(true)?; // b_substreams_present
    w.write_bool(false)?; // b_hsf_ext
    w.write_bool(true)?; // b_single_substream
    w.write_bool(true)?; // b_channel_coded；bitstream_version = 2 时 sus_ver = 1，没有 sus_ver 位
    w.write_bits(0, 1)?; // channel_mode = 0b0，单声道（`TS103190-2:v1.3.1:6.3.2.7.2` 表 56）
    w.write_bool(false)?; // b_sf_multiplier，fs_index = 1 时出现
    w.write_bool(false)?; // b_bitrate_info
    w.write_bool(true)?; // b_audio_ndot，frame_rate_factor = 1
    w.write_bits(AUDIO_SUBSTREAM_INDEX, 2)?; // substream_index，b_substreams_present = 1 时出现
    w.write_bool(false)?; // b_content_type
    Ok(())
}

/// `substream_index_table`（`TS103190-1:v1.4.1:4.2.3.11`）。`n_substreams = 2` 时 `b_size_present` 推定为 1，没有位。
fn write_substream_index_table(w: &mut BitWriter, substream_sizes: [usize; 2]) -> Result<()> {
    w.write_bits(SUBSTREAM_COUNT, 2)?;
    for size in substream_sizes {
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
fn audio_substream(spectrum: &LongFrameSpectrum, limit_bytes: usize) -> Result<Vec<u8>> {
    // audio_size 计入 audio_data 及其后的 fill_bits 和对齐位（`TS103190-1:v1.4.1:4.3.4.1`）。
    // audio_size 字段占 16 + 8k 位，audio_data 因此从字节边界开始，单独对齐后的字节数就是 audio_size。
    let mut audio = BitWriter::new(limit_bytes)?;
    write_single_channel_element(&mut audio, spectrum)?;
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
    // mono_data(0)（`TS103190-1:v1.4.1:4.2.6.2`）
    w.write_bits(0, 1)?; // spec_frontend = ASF
    // sf_info(ASF, 0, 0)：asf_transform_info() 与 asf_psy_info()
    w.write_bool(true)?; // b_long_frame，frame_len_base = 2048 ≥ 1536
    w.write_bits(u64::from(spectrum.max_sfb), 6)?; // max_sfb[0]，n_msfb_bits = 6（表 106）。长帧没有分组位
    // sf_data(ASF)（`TS103190-1:v1.4.1:4.2.7.3`）。max_sfb = 0 时前两段没有位。
    w.append(&spectrum.sections_and_lines)?; // asf_section_data() 与 asf_spectral_data()
    w.write_bits(u64::from(spectrum.reference_scale_factor), 8)?; // asf_scalefac_data()
    w.append(&spectrum.scale_factor_deltas)?;
    w.write_bool(false)?; // asf_snf_data()：b_snf_data_exists
    Ok(())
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
fn presentation_substream(limit_bytes: usize) -> Result<Vec<u8>> {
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
    // pres_ch_mode = 0、pres_ch_mode_core = −1 时，custom_dmx_data() 和 loud_corr() 都没有位
    // （`TS103190-2:v1.3.1:6.2.9.1`、`TS103190-2:v1.3.1:6.2.9.2`）。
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

    #[test]
    fn split_length_covers_the_extension_boundary() {
        assert_eq!(split_length(1023, 10), (1023, 0));
        assert_eq!(split_length(1024, 10), (0, 1));
        assert_eq!(split_length(32_767, 15), (32_767, 0));
        assert_eq!(split_length(32_768, 15), (0, 1));
    }
}
