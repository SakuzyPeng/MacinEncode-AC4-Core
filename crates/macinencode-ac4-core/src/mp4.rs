//! M1、M2、声道式 5.1 与 A-JOC 的 ISO BMFF（MP4）封装（`TS103190-2:v1.3.1:E`，ADR-0003 第 8 条、ADR-0004 第 8 条、
//! ADR-0005 第 6 条、ADR-0006、ADR-0008 第 4 条、ADR-0009 第 2 条）。
//!
//! 写出非分片的单轨文件，依次是 `ftyp`、`moov` 和 `mdat`。每个 sample 是一个 `raw_ac4_frame`，
//! 不带同步帧头（`TS103190-2:v1.3.1:E.3`）。M1 和 5.1 全部为同步样本。对象和 A-JOC 轨含依赖帧时，`stss` 列出每个全局 I 帧
//! （`TS103190-2:v1.3.1:E.2`）。movie 与 media 的时间刻度都是 48000，每个 sample 时长 2048（表 E.1）。
//!
//! `elst` 只有一条速率为 1 的编辑：`media_time = D`、`segment_duration = N`，播放时呈现媒体时间轴上的
//! `[D, D + N)`。`D` 是编码延迟，`N` 是输入采样数，都由编码结果给出（ADR-0003 第 8、9 条）。
//! 调用方负责让首帧的 `sequence_counter` 为 0（`TS103190-2:v1.3.1:E.2`）。
//!
//! 各子集的样本条目都写 `channelcount = 2`，声道或对象的组成由帧内 TOC 和 `dac4` 描述（ADR-0006）。
//! M2 的 `dac4` 描述直接编码的对象，5.1 的 `dac4` 描述一个声道式 5.1 子流，A-JOC 的 `dac4` 描述静态或动态核心
//! 和上混对象数。
//!
//! 所有盒都用 32 位大小和版本 0。数值放不下时返回 [`Error::ContainerFieldOverflow`]，不写 64 位字段。

use crate::bits::BitWriter;
use crate::error::{Error, Result};
use crate::frame::{
    AjocCoreLayout, AjocDownmix, AjocSampleInfo, FRAME_LENGTH, MAX_OBJECTS, SAMPLE_RATE, TocRate,
    ajoc_sample_info, toc_sync_flag,
};
use crate::rate::RateControl;

/// 一条编辑的呈现区间，单位为 48 kHz 采样。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EditWindow {
    /// 编码延迟 `D`，写入 `elst` 的 `media_time`。
    pub delay: u64,
    /// 呈现的采样数 `N`，即输入长度，写入 `elst` 的 `segment_duration`。
    pub samples: u64,
}

/// 单位矩阵（ISO/IEC 14496-12 中 `mvhd`、`tkhd` 的缺省值）。
const UNITY_MATRIX: [u32; 9] = [0x0001_0000, 0, 0, 0, 0x0001_0000, 0, 0, 0, 0x4000_0000];

/// `mdhd` 的语言码 `und`：每个字母减 0x60 后占 5 位。
const LANGUAGE_UND: u16 = 0x55C4;

/// 只含 C 声道组的 18 位声道掩码：数组首位是序号 17，所以序号 1（C）对应数值 0b10
/// （`TS103190-2:v1.3.1:E.10.3` 伪代码 E.3；表 G.1 中对应 CICP 1）。
const CHANNEL_GROUPS_C_ONLY: u64 = 0b10;

/// 5.1 的声道组：L/R（序号 0）、C（1）、Ls/Rs（2）和 LFE（6），数值的第 i 位对应序号 i。
/// 伪代码 E.3 对 `2 ≤ pres_ch_mode ≤ 10` 只置序号 0、1、2；ADR-0006 按表 A.27 和 E.10.2 的写入说明加置 LFE 的序号 6，
/// 与外部 5.1 码流读回的掩码相同。
const CHANNEL_GROUPS_FIVE_ONE: u64 = 0b100_0111;

/// `AC4SampleEntry.channelcount`。表 E.3 建议写首个 presentation 的输出声道数，并要求解码端忽略该值
/// （`TS103190-2:v1.3.1:E.4`）。ADR-0006 对三个子集统一采用 Dolby 对 AC-4 复用器给出的固定值 2。
const CHANNELCOUNT: u16 = 2;

/// 样本条目描述的码流配置。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StreamConfig {
    /// M1：单声道声道式子流。
    Mono,
    /// M2：1 或 2 个直接编码的动态对象。
    Objects(usize),
    /// ADR-0005：一个声道式 5.1 子流。
    FiveOne,
    /// ADR-0008、ADR-0009：一个 A-JOC 子流，五路静态核心上混 1–15 个动态对象，动态核心上混 1–20 个。
    /// `lfe` 为 ADR-0010 动态核心的独立 LFE，`dac4` 与无 LFE 时相同。`rate` 为 ADR-0011 的码率模式。
    /// `md_compat` 取自首样本的 TOC，各样本须相同（ADR-0018 第 3 条）。
    Ajoc {
        downmix: AjocDownmix,
        core_layout: AjocCoreLayout,
        objects: usize,
        lfe: bool,
        rate: RateControl,
        md_compat: u8,
    },
}

/// 写出 M1 的 MP4 文件。`raw_frames` 是按顺序排列的 `raw_ac4_frame`。
///
/// # Errors
///
/// - 空轨道返回 [`Error::EmptyTrack`]。
/// - 任一原始帧为空时返回 [`Error::EmptyRawFrame`]，并给出该帧在轨道中的序号。
/// - `edit` 为空区间或超出媒体时长时返回 [`Error::EditOutOfRange`]。
/// - 时长、帧长、帧数、盒长、偏移或 `elst.media_time` 超出对应字段范围时返回 [`Error::ContainerFieldOverflow`]。
/// - 无法为结果预留内存时返回 [`Error::OutputAllocationFailed`]。
pub fn write_mp4<F: AsRef<[u8]>>(raw_frames: &[F], edit: EditWindow) -> Result<Vec<u8>> {
    write_track(raw_frames, edit, StreamConfig::Mono)
}

/// 写出 M2 的 MP4 文件：`raw_frames` 是 [`crate::write_object_frame`] 写出的帧，每帧载 `objects` 个对象。
///
/// # Errors
///
/// - `objects` 不是 1 或 2：[`Error::UnsupportedObjectCount`]。
/// - TOC 的码率信令超出 M2 子集（`b_wait_frames = 0`）或同步标志不可读：[`Error::InvalidObjectToc`]。
/// - 首样本依赖前帧：[`Error::FirstFrameNeedsPreroll`]。
/// - 其余同 [`write_mp4`]。
pub fn write_object_mp4<F: AsRef<[u8]>>(
    raw_frames: &[F],
    edit: EditWindow,
    objects: usize,
) -> Result<Vec<u8>> {
    if objects == 0 || objects > MAX_OBJECTS {
        return Err(Error::UnsupportedObjectCount {
            objects,
            max: MAX_OBJECTS,
        });
    }
    write_track(raw_frames, edit, StreamConfig::Objects(objects))
}

/// 将 `write_ajoc_frame`、`write_aspx_ajoc_frame`、`write_dynamic_ajoc_frame` 或 `write_constant_rate_ajoc_frame` 写出的
/// 原始帧封装为 MP4。核心为 `downmix`，每帧上混 `objects` 个全带对象，`lfe` 声明动态核心是否带独立 LFE，`rate` 声明码率模式
/// （ADR-0008 第 4 条、ADR-0009 第 2、3 条、ADR-0010 第 3 条、ADR-0011 第 4 条）。
/// 恒定码率时逐样本核对 TOC 的 `wait_frames = 0` 和第 k 个样本长度等于 [`crate::rate::ConstantBitRate::frame_bytes`]，
/// `dac4` 写 `bit_rate_mode = 1`、目标码率及其精度；固定量化时样本不得声明码率，`dac4` 写码率未知。
/// 逐样本解析 TOC，核对核心写法、上混对象数和 `b_lfe`。按各子流的实际范围核对 `audio_size`、固定的音频 metadata 和
/// presentation 字段。混有依赖帧时按 TOC 的 `b_iframe_global` 写出 `stss`。`dac4` 只描述全带拓扑，不随 LFE 改变。
/// `dac4` 的 `md_compat` 取首样本 TOC 的值，其余样本须相同（`TS103190-2:v1.3.1:E.10.2`，ADR-0018 第 3 条）。
///
/// # Errors
///
/// - `objects` 超出核心的上限 [`AjocDownmix::max_objects`]：[`Error::UnsupportedObjectCount`]。
/// - 静态核心声明了 LFE 或恒定码率：[`Error::LfeNeedsDynamicCore`]、[`Error::ConstantRateNeedsDynamicCore`]。
/// - TOC 同步标志不可读或首样本依赖前帧：[`Error::InvalidObjectToc`]、[`Error::FirstFrameNeedsPreroll`]。
/// - 样本的 TOC、子流边界或固定元数据与本子集不符：[`Error::InvalidObjectToc`]。
/// - 样本的核心写法、对象数或 `b_lfe` 与轨道不同，报告首个不符的样本：[`Error::AjocTrackDownmixMismatch`]、
///   [`Error::AjocTrackObjectCountMismatch`]、[`Error::AjocTrackLfeMismatch`]。
/// - 样本的码率信令与声明不同，或恒定码率样本的长度不符：[`Error::AjocTrackRateMismatch`]、
///   [`Error::AjocTrackFrameSizeMismatch`]。
/// - 样本的 `md_compat` 与首样本不同：[`Error::AjocTrackMdCompatMismatch`]。
/// - A-SPX 依赖帧所在的随机访问区间缺少配置：[`Error::AjocTrackMissingAspxConfig`]。
/// - 其余同 [`write_mp4`]。
pub fn write_ajoc_mp4<F: AsRef<[u8]>>(
    raw_frames: &[F],
    edit: EditWindow,
    downmix: AjocDownmix,
    objects: usize,
    lfe: bool,
    rate: RateControl,
) -> Result<Vec<u8>> {
    write_ajoc_track(
        raw_frames,
        edit,
        downmix,
        AjocCoreLayout::Five,
        objects,
        lfe,
        rate,
    )
}

/// 把 M9 的动态核心样本封装为单轨 MP4。全带路数与兼容等级整轨不变。
///
/// # Errors
///
/// 与 [`write_ajoc_mp4`] 相同。样本的核心路数与 `core_layout` 不符时，
/// 返回 [`Error::AjocTrackCoreChannelsMismatch`]，指出首个不符的样本。
pub fn write_dynamic_ajoc_mp4<F: AsRef<[u8]>>(
    raw_frames: &[F],
    edit: EditWindow,
    core_layout: AjocCoreLayout,
    objects: usize,
    lfe: bool,
    rate: RateControl,
) -> Result<Vec<u8>> {
    write_ajoc_track(
        raw_frames,
        edit,
        AjocDownmix::Dynamic,
        core_layout,
        objects,
        lfe,
        rate,
    )
}

fn write_ajoc_track<F: AsRef<[u8]>>(
    raw_frames: &[F],
    edit: EditWindow,
    downmix: AjocDownmix,
    core_layout: AjocCoreLayout,
    objects: usize,
    lfe: bool,
    rate: RateControl,
) -> Result<Vec<u8>> {
    if objects == 0 || objects > downmix.max_objects() {
        return Err(Error::UnsupportedObjectCount {
            objects,
            max: downmix.max_objects(),
        });
    }
    if lfe && downmix == AjocDownmix::Static {
        return Err(Error::LfeNeedsDynamicCore);
    }
    if matches!(rate, RateControl::Constant(_)) && downmix == AjocDownmix::Static {
        return Err(Error::ConstantRateNeedsDynamicCore);
    }
    // dac4 写在样本之前，所以先读首样本的 md_compat。首样本读不出时，write_track 按原有顺序报告空轨、编辑区间、空样本
    // 或 TOC 错误，占位的 0 不会写出。
    let md_compat = raw_frames
        .first()
        .and_then(|first| ajoc_sample_info(first.as_ref()))
        .map_or(0, |info| info.md_compat);
    let config = StreamConfig::Ajoc {
        downmix,
        core_layout,
        objects,
        lfe,
        rate,
        md_compat,
    };
    write_track(raw_frames, edit, config)
}

/// 写出 ADR-0005 声道式 5.1 的 MP4 文件：`raw_frames` 是 [`crate::write_five_one_frame`] 写出的帧，全部为同步样本。
///
/// # Errors
///
/// 同 [`write_mp4`]。
pub fn write_five_one_mp4<F: AsRef<[u8]>>(raw_frames: &[F], edit: EditWindow) -> Result<Vec<u8>> {
    write_track(raw_frames, edit, StreamConfig::FiveOne)
}

fn write_track<F: AsRef<[u8]>>(
    raw_frames: &[F],
    edit: EditWindow,
    config: StreamConfig,
) -> Result<Vec<u8>> {
    if raw_frames.is_empty() {
        return Err(Error::EmptyTrack);
    }
    let frame_count = u32_field(raw_frames.len(), "sample_count")?;
    let media_samples = u64::from(frame_count)
        .checked_mul(u64::from(FRAME_LENGTH))
        .ok_or(Error::ContainerFieldOverflow {
            field: "mdhd duration",
        })?;
    let edit_end = edit.delay.checked_add(edit.samples);
    if edit.samples == 0 || edit_end.is_none_or(|end| end > media_samples) {
        return Err(Error::EditOutOfRange {
            delay: edit.delay,
            samples: edit.samples,
            media_samples,
        });
    }
    let media_duration = u32_field(media_samples, "mdhd duration")?;
    let segment_duration = u32_field(edit.samples, "elst segment_duration")?;
    let media_time = i32::try_from(edit.delay).map_err(|_| Error::ContainerFieldOverflow {
        field: "elst media_time",
    })?;
    let samples: Vec<_> = raw_frames.iter().map(AsRef::as_ref).collect();
    let mdat_size = mdat_size(samples.iter().map(|sample| sample.len()))?;
    let stss = match config {
        StreamConfig::Mono | StreamConfig::FiveOne => Vec::new(),
        StreamConfig::Objects(_) => object_sync_sample_box(&samples, |index, sample| {
            toc_sync_flag(sample, TocRate::Unspecified).ok_or(Error::InvalidObjectToc { index })
        })?,
        StreamConfig::Ajoc {
            downmix,
            core_layout,
            objects,
            lfe,
            rate,
            md_compat,
        } => {
            let mut sync_sample_aspx = None;
            object_sync_sample_box(&samples, |index, sample| {
                let AjocSampleInfo {
                    downmix: found_downmix,
                    core_layout: found_core_layout,
                    objects: found,
                    independent,
                    aspx,
                    lfe: found_lfe,
                    constant_rate,
                    md_compat: found_md_compat,
                } = ajoc_sample_info(sample).ok_or(Error::InvalidObjectToc { index })?;
                let declared = matches!(rate, RateControl::Constant(_));
                if constant_rate != declared {
                    return Err(Error::AjocTrackRateMismatch {
                        index,
                        expected: declared,
                        found: constant_rate,
                    });
                }
                if let RateControl::Constant(rate) = rate {
                    let frame = u64::try_from(index).unwrap_or(u64::MAX);
                    let expected = rate.frame_bytes(frame)?;
                    if sample.len() != expected {
                        return Err(Error::AjocTrackFrameSizeMismatch {
                            index,
                            expected,
                            found: sample.len(),
                        });
                    }
                }
                if found_downmix != downmix {
                    return Err(Error::AjocTrackDownmixMismatch {
                        index,
                        expected: downmix,
                        found: found_downmix,
                    });
                }
                if found_core_layout != core_layout {
                    return Err(Error::AjocTrackCoreChannelsMismatch {
                        index,
                        expected: core_layout.channels(),
                        found: found_core_layout.channels(),
                    });
                }
                if found != objects {
                    return Err(Error::AjocTrackObjectCountMismatch {
                        index,
                        expected: objects,
                        found,
                    });
                }
                if found_lfe != lfe {
                    return Err(Error::AjocTrackLfeMismatch {
                        index,
                        expected: lfe,
                        found: found_lfe,
                    });
                }
                if found_md_compat != md_compat {
                    return Err(Error::AjocTrackMdCompatMismatch {
                        index,
                        expected: md_compat,
                        found: found_md_compat,
                    });
                }
                if independent {
                    sync_sample_aspx = Some(aspx);
                } else if aspx && sync_sample_aspx == Some(false) {
                    return Err(Error::AjocTrackMissingAspxConfig { index });
                }
                Ok(independent)
            })?
        }
    };
    let track = Track {
        config,
        frame_count,
        media_duration,
        segment_duration,
        media_time,
        samples,
        stss,
    };
    let ftyp = ftyp()?;
    // stco 的大小与偏移值无关，先用 0 量出 moov 的长度，再写入真实偏移。
    let prefix_len =
        ftyp.len()
            .checked_add(track.moov(0)?.len())
            .ok_or(Error::ContainerFieldOverflow {
                field: "stco chunk_offset",
            })?;
    let chunk_offset = prefix_len
        .checked_add(8)
        .and_then(|offset| u32::try_from(offset).ok())
        .ok_or(Error::ContainerFieldOverflow {
            field: "stco chunk_offset",
        })?;
    let moov = track.moov(chunk_offset)?;
    let file_len = usize::try_from(mdat_size)
        .ok()
        .and_then(|bytes| prefix_len.checked_add(bytes))
        .ok_or(Error::ContainerFieldOverflow { field: "file size" })?;

    let mut file = Vec::new();
    file.try_reserve_exact(file_len)
        .map_err(|_| Error::OutputAllocationFailed { bytes: file_len })?;
    file.extend_from_slice(&ftyp);
    file.extend_from_slice(&moov);
    push_u32(&mut file, mdat_size);
    file.extend_from_slice(b"mdat");
    for sample in track.samples {
        file.extend_from_slice(sample);
    }
    Ok(file)
}

/// 按实际 TOC 的 `b_iframe_global` 列出全部同步样本（`TS103190-2:v1.3.1:E.2`、E.3）。
fn object_sync_sample_box(
    samples: &[&[u8]],
    mut sync_flag: impl FnMut(usize, &[u8]) -> Result<bool>,
) -> Result<Vec<u8>> {
    let mut entries = Vec::new();
    for (index, sample) in samples.iter().enumerate() {
        if sync_flag(index, sample)? {
            entries.push(u32_field(index.saturating_add(1), "stss sample_number")?);
        } else if index == 0 {
            return Err(Error::FirstFrameNeedsPreroll);
        }
    }
    if entries.len() == samples.len() {
        return Ok(Vec::new());
    }
    let mut body = Vec::new();
    push_u32(&mut body, u32_field(entries.len(), "stss entry_count")?);
    for number in entries {
        push_u32(&mut body, number);
    }
    full_boxed(*b"stss", 0, &body)
}

/// 在复制第一帧前核对每个样本和整个 mdat 的长度，盒头占 8 字节。
fn mdat_size(sample_sizes: impl Iterator<Item = usize>) -> Result<u32> {
    let mut total = 8_u32;
    for (index, size) in sample_sizes.enumerate() {
        if size == 0 {
            return Err(Error::EmptyRawFrame { index: Some(index) });
        }
        let size = u32_field(size, "stsz entry_size")?;
        total = total
            .checked_add(size)
            .ok_or(Error::ContainerFieldOverflow { field: "mdat size" })?;
    }
    Ok(total)
}

/// stsz 和 mdat 引用相同的帧数据。
struct Track<'a> {
    config: StreamConfig,
    samples: Vec<&'a [u8]>,
    stss: Vec<u8>,
    frame_count: u32,
    media_duration: u32,
    segment_duration: u32,
    media_time: i32,
}

impl Track<'_> {
    fn moov(&self, chunk_offset: u32) -> Result<Vec<u8>> {
        let mvhd = self.mvhd()?;
        let trak = self.trak(chunk_offset)?;
        boxed(*b"moov", &[mvhd, trak].concat())
    }

    /// `mvhd`，版本 0。时长按 movie 时间刻度计，等于编辑的呈现长度。
    fn mvhd(&self) -> Result<Vec<u8>> {
        let mut body = Vec::new();
        push_u32(&mut body, 0); // creation_time
        push_u32(&mut body, 0); // modification_time
        push_u32(&mut body, SAMPLE_RATE); // timescale
        push_u32(&mut body, self.segment_duration); // duration
        push_u32(&mut body, 0x0001_0000); // rate 1.0
        push_u16(&mut body, 0x0100); // volume 1.0
        body.extend_from_slice(&[0; 10]); // reserved：16 位加 2 个 32 位
        for value in UNITY_MATRIX {
            push_u32(&mut body, value);
        }
        body.extend_from_slice(&[0; 24]); // pre_defined
        push_u32(&mut body, 2); // next_track_ID
        full_boxed(*b"mvhd", 0, &body)
    }

    fn trak(&self, chunk_offset: u32) -> Result<Vec<u8>> {
        let tkhd = self.tkhd()?;
        let edts = boxed(*b"edts", &self.elst()?)?;
        let mdia = self.mdia(chunk_offset)?;
        boxed(*b"trak", &[tkhd, edts, mdia].concat())
    }

    /// `tkhd`，版本 0，flags 为 track_enabled | track_in_movie。时长等于编辑的呈现长度。
    fn tkhd(&self) -> Result<Vec<u8>> {
        let mut body = Vec::new();
        push_u32(&mut body, 0); // creation_time
        push_u32(&mut body, 0); // modification_time
        push_u32(&mut body, 1); // track_ID
        push_u32(&mut body, 0); // reserved
        push_u32(&mut body, self.segment_duration); // duration
        body.extend_from_slice(&[0; 8]); // reserved
        push_u16(&mut body, 0); // layer
        push_u16(&mut body, 0); // alternate_group
        push_u16(&mut body, 0x0100); // volume：音频轨为 1.0
        push_u16(&mut body, 0); // reserved
        for value in UNITY_MATRIX {
            push_u32(&mut body, value);
        }
        push_u32(&mut body, 0); // width
        push_u32(&mut body, 0); // height
        full_boxed(*b"tkhd", 0x0000_0003, &body)
    }

    /// `elst`，版本 0，一条编辑：`[media_time, media_time + segment_duration)`，速率 1。
    fn elst(&self) -> Result<Vec<u8>> {
        let mut body = Vec::new();
        push_u32(&mut body, 1); // entry_count
        push_u32(&mut body, self.segment_duration);
        body.extend_from_slice(&self.media_time.to_be_bytes());
        push_u16(&mut body, 1); // media_rate_integer
        push_u16(&mut body, 0); // media_rate_fraction
        full_boxed(*b"elst", 0, &body)
    }

    fn mdia(&self, chunk_offset: u32) -> Result<Vec<u8>> {
        let mdhd = self.mdhd()?;
        let hdlr = hdlr()?;
        let minf = self.minf(chunk_offset)?;
        boxed(*b"mdia", &[mdhd, hdlr, minf].concat())
    }

    /// `mdhd`，版本 0，时间刻度 48000（表 E.1），时长为全部帧的采样数。
    fn mdhd(&self) -> Result<Vec<u8>> {
        let mut body = Vec::new();
        push_u32(&mut body, 0); // creation_time
        push_u32(&mut body, 0); // modification_time
        push_u32(&mut body, SAMPLE_RATE); // timescale
        push_u32(&mut body, self.media_duration); // duration
        push_u16(&mut body, LANGUAGE_UND);
        push_u16(&mut body, 0); // pre_defined
        full_boxed(*b"mdhd", 0, &body)
    }

    fn minf(&self, chunk_offset: u32) -> Result<Vec<u8>> {
        let mut smhd_body = Vec::new();
        push_u16(&mut smhd_body, 0); // balance
        push_u16(&mut smhd_body, 0); // reserved
        let smhd = full_boxed(*b"smhd", 0, &smhd_body)?;
        let dinf = dinf()?;
        let stbl = self.stbl(chunk_offset)?;
        boxed(*b"minf", &[smhd, dinf, stbl].concat())
    }

    fn stbl(&self, chunk_offset: u32) -> Result<Vec<u8>> {
        let stsd = stsd(self.config)?;

        let mut stts = Vec::new();
        push_u32(&mut stts, 1); // entry_count
        push_u32(&mut stts, self.frame_count);
        push_u32(&mut stts, FRAME_LENGTH); // sample_delta（表 E.1）
        let stts = full_boxed(*b"stts", 0, &stts)?;

        // 全部 sample 放在一个 chunk 中。
        let mut stsc = Vec::new();
        push_u32(&mut stsc, 1); // entry_count
        push_u32(&mut stsc, 1); // first_chunk
        push_u32(&mut stsc, self.frame_count); // samples_per_chunk
        push_u32(&mut stsc, 1); // sample_description_index
        let stsc = full_boxed(*b"stsc", 0, &stsc)?;

        let mut stsz = Vec::new();
        push_u32(&mut stsz, 0); // sample_size：各帧长度不同
        push_u32(&mut stsz, self.frame_count);
        for sample in &self.samples {
            push_u32(&mut stsz, u32_field(sample.len(), "stsz entry_size")?);
        }
        let stsz = full_boxed(*b"stsz", 0, &stsz)?;

        let mut stco = Vec::new();
        push_u32(&mut stco, 1); // entry_count
        push_u32(&mut stco, chunk_offset);
        let stco = full_boxed(*b"stco", 0, &stco)?;

        let mut body = [stsd, stts, stsc, stsz, stco].concat();
        body.extend_from_slice(&self.stss);
        boxed(*b"stbl", &body)
    }
}

/// `ftyp`：主品牌 `isom`，兼容 `isom` 与 `mp42`。品牌选择是工程选择。
fn ftyp() -> Result<Vec<u8>> {
    let mut body = Vec::new();
    body.extend_from_slice(b"isom"); // major_brand
    push_u32(&mut body, 0); // minor_version
    body.extend_from_slice(b"isom");
    body.extend_from_slice(b"mp42");
    boxed(*b"ftyp", &body)
}

/// `hdlr`：音频轨的 handler_type 为 `soun`（`TS103190-2:v1.3.1:E.2`）。
fn hdlr() -> Result<Vec<u8>> {
    let mut body = Vec::new();
    push_u32(&mut body, 0); // pre_defined
    body.extend_from_slice(b"soun"); // handler_type
    body.extend_from_slice(&[0; 12]); // reserved
    body.extend_from_slice(b"SoundHandler\0"); // name
    full_boxed(*b"hdlr", 0, &body)
}

/// `dinf`：一条自包含的 `url ` 数据引用（flags = 1）。
fn dinf() -> Result<Vec<u8>> {
    let url = full_boxed(*b"url ", 0x0000_0001, &[])?;
    let mut dref = Vec::new();
    push_u32(&mut dref, 1); // entry_count
    dref.extend_from_slice(&url);
    let dref = full_boxed(*b"dref", 0, &dref)?;
    boxed(*b"dinf", &dref)
}

/// `stsd`，一个 `AC4SampleEntry`（`TS103190-2:v1.3.1:E.4`）。
fn stsd(config: StreamConfig) -> Result<Vec<u8>> {
    let mut entry = Vec::new();
    entry.extend_from_slice(&[0; 6]); // SampleEntry.reserved
    push_u16(&mut entry, 1); // data_reference_index
    entry.extend_from_slice(&[0; 8]); // AudioSampleEntry.reserved
    push_u16(&mut entry, CHANNELCOUNT);
    push_u16(&mut entry, 16); // samplesize（表 E.3）
    push_u16(&mut entry, 0); // pre_defined
    push_u16(&mut entry, 0); // reserved
    // samplerate 是 16.16 定点数：整数部分 48000 占高 16 位，小数部分为 0。
    let rate = u16::try_from(SAMPLE_RATE).map_err(|_| Error::ContainerFieldOverflow {
        field: "samplerate",
    })?;
    push_u16(&mut entry, rate);
    push_u16(&mut entry, 0);
    entry.extend_from_slice(&boxed(*b"dac4", &ac4_dsi_v1(config)?)?);
    let sample_entry = boxed(*b"ac-4", &entry)?;
    let mut body = Vec::new();
    push_u32(&mut body, 1); // entry_count
    body.extend_from_slice(&sample_entry);
    full_boxed(*b"stsd", 0, &body)
}

/// `ac4_dsi_v1`（`TS103190-2:v1.3.1:E.6`），字段取值见 ADR-0003 第 8 条。
fn ac4_dsi_v1(config: StreamConfig) -> Result<Vec<u8>> {
    let presentation = ac4_presentation_v1_dsi(config)?;
    let pres_bytes =
        u8::try_from(presentation.len()).map_err(|_| Error::ContainerFieldOverflow {
            field: "pres_bytes",
        })?;
    let mut w = BitWriter::new(64)?;
    w.write_bits(1, 3)?; // ac4_dsi_version
    w.write_bits(2, 7)?; // bitstream_version
    w.write_bits(1, 1)?; // fs_index
    w.write_bits(13, 4)?; // frame_rate_index
    w.write_bits(1, 9)?; // n_presentations
    w.write_bool(false)?; // b_program_id，bitstream_version > 1 时出现
    // ac4_bitrate_dsi（`TS103190-2:v1.3.1:E.7.1`）：b_wait_frames = 0 时 bit_rate_mode = 3，码率未知。恒定码率的
    // 全部样本写 wait_frames = 0，bit_rate_mode = 1，精度覆盖有限样本序列的平均码率（ADR-0011 第 4 条）。
    match config {
        StreamConfig::Ajoc {
            rate: RateControl::Constant(rate),
            ..
        } => {
            w.write_bits(1, 2)?; // bit_rate_mode
            w.write_bits(u64::from(rate.bit_rate()), 32)?; // bit_rate
            w.write_bits(u64::from(rate.precision()), 32)?; // bit_rate_precision
        }
        _ => {
            w.write_bits(3, 2)?; // bit_rate_mode
            w.write_bits(0, 32)?; // bit_rate
            w.write_bits(0xFFFF_FFFF, 32)?; // bit_rate_precision
        }
    }
    w.byte_align();
    w.write_bits(1, 8)?; // presentation_version
    w.write_bits(u64::from(pres_bytes), 8)?; // pres_bytes，小于 255，不需要 add_pres_bytes
    w.write_bytes(&presentation)?;
    w.finish()
}

/// `ac4_presentation_v1_dsi`（`TS103190-2:v1.3.1:E.10.1`），含 `ac4_substream_group_dsi`（E.11.1）。
///
/// M2 的字段取值见 ADR-0004 第 8 条：`md_compat = 1`，presentation 不是声道式的，不写声道模式和声道组；
/// 子流组的 `n_substreams` 等于音频子流数，每个子流只含动态对象。5.1 见 ADR-0005 第 6 条：`md_compat = 1`，
/// 声道模式 5.1，presentation 与唯一子流的声道组相同。M1、M2 与 5.1 的核心解码标志见 ADR-0006。
/// M3 见 ADR-0008 第 4 条：presentation 不是声道式的，另声明 5.0 核心；唯一子流写 A-JOC 的对象数。
/// M4-1 的动态核心见 ADR-0009 第 2 条：核心解码不是声道式的，子流另写核心对象数。A-JOC 的 `md_compat` 见
/// ADR-0018 第 3 条。
fn ac4_presentation_v1_dsi(config: StreamConfig) -> Result<Vec<u8>> {
    let mut w = BitWriter::new(32)?;
    w.write_bits(0x1F, 5)?; // presentation_config_v1：b_single_substream_group = 1
    let md_compat = match config {
        StreamConfig::Mono => 0,
        StreamConfig::Objects(_) | StreamConfig::FiveOne => 1,
        StreamConfig::Ajoc { md_compat, .. } => u64::from(md_compat),
    };
    w.write_bits(md_compat, 3)?; // md_compat，与 TOC 相同
    w.write_bool(false)?; // b_presentation_id
    w.write_bits(0, 2)?; // dsi_frame_rate_multiply_info（表 E.12）
    w.write_bits(0, 2)?; // dsi_frame_rate_fractions_info（表 E.13）
    w.write_bits(0, 5)?; // presentation_emdf_version
    w.write_bits(0, 10)?; // presentation_key_id
    match config {
        StreamConfig::Mono => {
            w.write_bool(true)?; // b_presentation_channel_coded
            w.write_bits(0, 5)?; // dsi_presentation_ch_mode：单声道
            w.write_bits(0, 6)?; // reserved_zero
            w.write_bits(CHANNEL_GROUPS_C_ONLY, 18)?; // presentation_v1_channel_groups
        }
        StreamConfig::FiveOne => {
            w.write_bool(true)?; // b_presentation_channel_coded
            // dsi_presentation_ch_mode = pres_ch_mode = 4；只有 11–14 才另写后方声道和顶层声道对。
            w.write_bits(4, 5)?;
            w.write_bits(0, 6)?; // reserved_zero
            w.write_bits(CHANNEL_GROUPS_FIVE_ONE, 18)?; // presentation_v1_channel_groups
        }
        StreamConfig::Objects(_) | StreamConfig::Ajoc { .. } => w.write_bool(false)?, // b_presentation_channel_coded
    }
    if let StreamConfig::Ajoc { downmix, .. } = config {
        // E.10.2：任一子流组为 b_channel_coded = 0、b_ajoc = 1 时该标志为真。
        w.write_bool(true)?; // b_presentation_core_differs
        match downmix {
            AjocDownmix::Static => {
                // 核心是 pres_ch_mode_core = 3 的 5.0（表 E.14）。
                w.write_bool(true)?; // b_presentation_core_channel_coded
                w.write_bits(0, 2)?; // dsi_presentation_channel_mode_core
            }
            // 动态核心的 pres_ch_mode_core 为 −1（伪代码 26），核心解码不是声道式的（ADR-0009 第 2 条）。
            AjocDownmix::Dynamic => w.write_bool(false)?, // b_presentation_core_channel_coded
        }
    } else {
        // M1、M2 与 5.1 的 pres_ch_mode_core 都为 −1，表 E.11 的编码栏在此条件下要求 b_presentation_core_differs = 1，
        // ADR-0006 采用 Dolby 公开复用器的互操作取值 0。于是不写 b_presentation_core_channel_coded 和
        // dsi_presentation_channel_mode_core，直接写 b_presentation_filter（E.10.1）。
        w.write_bool(false)?; // b_presentation_core_differs
    }
    w.write_bool(false)?; // b_presentation_filter
    // presentation_config_v1 = 0x1F：一个 ac4_substream_group_dsi。
    w.write_bool(true)?; // b_substreams_present
    w.write_bool(false)?; // b_hsf_ext
    match config {
        StreamConfig::Mono | StreamConfig::FiveOne => {
            let groups = if config == StreamConfig::FiveOne {
                CHANNEL_GROUPS_FIVE_ONE
            } else {
                CHANNEL_GROUPS_C_ONLY
            };
            w.write_bool(true)?; // b_channel_coded
            w.write_bits(1, 8)?; // n_substreams
            w.write_bits(0, 2)?; // dsi_sf_multiplier（`TS103190-1:v1.4.1` 表 E.5d）
            w.write_bool(false)?; // b_substream_bitrate_indicator
            w.write_bits(0, 6)?; // reserved_zero
            w.write_bits(groups, 18)?; // dsi_substream_channel_groups
        }
        StreamConfig::Objects(objects) => {
            w.write_bool(false)?; // b_channel_coded
            let count = u64::try_from(objects).map_err(|_| Error::ContainerFieldOverflow {
                field: "n_substreams",
            })?;
            w.write_bits(count, 8)?; // n_substreams：音频子流数（E.11.2）
            for _ in 0..objects {
                w.write_bits(0, 2)?; // dsi_sf_multiplier
                w.write_bool(false)?; // b_substream_bitrate_indicator
                w.write_bool(false)?; // b_ajoc
                w.write_bool(false)?; // b_substream_contains_bed_objects
                w.write_bool(true)?; // b_substream_contains_dynamic_objects
                w.write_bool(false)?; // b_substream_contains_ISF_objects
                w.write_bool(false)?; // reserved
            }
        }
        // 子流 DSI 的对象数只计全带信号，LFE 不改变 dac4（TS103190-2:v1.3.1:E.11，ADR-0010 依据 6）。
        StreamConfig::Ajoc {
            downmix,
            core_layout,
            objects,
            ..
        } => {
            w.write_bool(false)?; // b_channel_coded
            w.write_bits(1, 8)?; // n_substreams：一个 A-JOC 子流
            w.write_bits(0, 2)?; // dsi_sf_multiplier
            w.write_bool(false)?; // b_substream_bitrate_indicator
            w.write_bool(true)?; // b_ajoc
            match downmix {
                AjocDownmix::Static => w.write_bool(true)?, // b_static_dmx
                AjocDownmix::Dynamic => {
                    w.write_bool(false)?; // b_static_dmx
                    w.write_bits(core_layout.count_code(), 4)?; // n_dmx_objects_minus1：与 TOC 的 n_fullband_dmx_signals_minus1 相同
                }
            }
            let minus1 = objects
                .checked_sub(1)
                .and_then(|n| u64::try_from(n).ok())
                .ok_or(Error::ContainerFieldOverflow {
                    field: "n_umx_objects_minus1",
                })?;
            w.write_bits(minus1, 6)?; // n_umx_objects_minus1
            w.write_bool(false)?; // b_substream_contains_bed_objects
            w.write_bool(true)?; // b_substream_contains_dynamic_objects
            w.write_bool(false)?; // b_substream_contains_ISF_objects
            w.write_bool(false)?; // reserved
        }
    }
    w.write_bool(false)?; // b_content_type
    w.write_bool(false)?; // b_pre_virtualized
    w.write_bool(false)?; // b_add_emdf_substreams
    w.write_bool(false)?; // b_presentation_bitrate_info
    w.write_bool(false)?; // b_alternative
    w.byte_align();
    // 可选尾字节，ADR-0003 第 8 条为兼容 GPAC 26.02 写出：de_indicator、immersive_audio_indicator、
    // 4 位保留、b_extended_presentation_id 和 1 位保留，全为 0。
    w.write_bits(0, 8)?;
    w.finish()
}

/// 普通盒：32 位大小、4 字节类型和内容。
fn boxed(kind: [u8; 4], body: &[u8]) -> Result<Vec<u8>> {
    let size = body
        .len()
        .checked_add(8)
        .and_then(|size| u32::try_from(size).ok())
        .ok_or(Error::ContainerFieldOverflow { field: "box size" })?;
    let mut out = Vec::with_capacity(body.len().saturating_add(8));
    out.extend_from_slice(&size.to_be_bytes());
    out.extend_from_slice(&kind);
    out.extend_from_slice(body);
    Ok(out)
}

/// FullBox：版本 0 加 24 位 flags，再接内容。
fn full_boxed(kind: [u8; 4], flags: u32, body: &[u8]) -> Result<Vec<u8>> {
    let mut content = Vec::with_capacity(body.len().saturating_add(4));
    content.push(0); // version
    content.extend(flags.to_be_bytes().into_iter().skip(1));
    content.extend_from_slice(body);
    boxed(kind, &content)
}

fn push_u16(out: &mut Vec<u8>, value: u16) {
    out.extend_from_slice(&value.to_be_bytes());
}

fn push_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_be_bytes());
}

/// 把数值换算成 32 位字段，放不下时报告字段名。
fn u32_field<T: TryInto<u32>>(value: T, field: &'static str) -> Result<u32> {
    value
        .try_into()
        .map_err(|_| Error::ContainerFieldOverflow { field })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::tests::hex;
    use crate::frame::{LongFrameSpectrum, SequenceCounter, write_raw_frame};

    /// 按 ADR-0003 第 8 条和 ADR-0006 逐位推导的 `ac4_dsi_v1`，与测试外的 Python 位级原型结果一致。
    const EXPECTED_DSI: &str = "20ba01600000001fffffffe0010ef80000080000008a020000008000";

    /// 读出 `bytes` 中从 `at` 开始的 `N` 个字节。
    fn take<const N: usize>(bytes: &[u8], at: usize) -> [u8; N] {
        let end = at.checked_add(N).expect("偏移不溢出");
        bytes
            .get(at..end)
            .and_then(|slice| slice.try_into().ok())
            .expect("字段在范围内")
    }

    fn be_u32(bytes: &[u8], at: usize) -> u32 {
        u32::from_be_bytes(take(bytes, at))
    }

    fn be_u16(bytes: &[u8], at: usize) -> u16 {
        u16::from_be_bytes(take(bytes, at))
    }

    /// 把连续的盒拆成（类型，内容）。
    fn boxes(mut data: &[u8]) -> Vec<([u8; 4], &[u8])> {
        let mut out = Vec::new();
        while !data.is_empty() {
            let size = usize::try_from(be_u32(data, 0)).expect("盒大小");
            let kind = take::<4>(data, 4);
            let body = data.get(8..size).expect("盒内容在范围内");
            out.push((kind, body));
            data = data.get(size..).expect("剩余部分");
        }
        out
    }

    /// 在连续的盒中找出唯一一个给定类型的盒。
    fn child<'a>(data: &'a [u8], kind: &[u8; 4]) -> &'a [u8] {
        let found: Vec<&[u8]> = boxes(data)
            .into_iter()
            .filter(|(k, _)| k == kind)
            .map(|(_, body)| body)
            .collect();
        match found.as_slice() {
            [body] => body,
            _ => panic!("应恰有一个 {:?}", core::str::from_utf8(kind)),
        }
    }

    /// 沿路径向下找容器盒。
    fn path<'a>(data: &'a [u8], kinds: &[&[u8; 4]]) -> &'a [u8] {
        kinds.iter().fold(data, |body, kind| child(body, kind))
    }

    fn silent_frames(count: usize) -> Vec<Vec<u8>> {
        let spectrum = LongFrameSpectrum::zero(100);
        let mut counter = SequenceCounter::FIRST;
        (0..count)
            .map(|_| {
                let frame = write_raw_frame(counter, &spectrum, 64).expect("帧应放得下");
                counter = counter.next();
                frame
            })
            .collect()
    }

    #[test]
    fn dsi_matches_the_bit_level_derivation() {
        let dsi = ac4_dsi_v1(StreamConfig::Mono).expect("DSI 应放得下");
        assert_eq!(dsi, hex(EXPECTED_DSI));
        // 唯一的 presentation 条目：presentation_version = 1，pres_bytes = 14，计入可选尾字节。
        assert_eq!(dsi.get(12..14), Some([1, 14].as_slice()));
        assert_eq!(dsi.len(), 28);
    }

    #[test]
    fn writes_the_m1_track_layout() {
        let frames = silent_frames(12);
        let edit = EditWindow {
            delay: 1000,
            samples: 2049,
        };
        let file = write_mp4(&frames, edit).expect("文件应能写出");

        let top: Vec<[u8; 4]> = boxes(&file).into_iter().map(|(kind, _)| kind).collect();
        assert_eq!(top, [*b"ftyp", *b"moov", *b"mdat"]);
        assert_eq!(child(&file, b"ftyp"), b"isom\0\0\0\0isommp42");

        let moov = child(&file, b"moov");
        let mvhd = child(moov, b"mvhd");
        assert_eq!(be_u32(mvhd, 12), 48_000); // timescale
        assert_eq!(be_u32(mvhd, 16), 2049); // duration = N

        let trak = child(moov, b"trak");
        let tkhd = child(trak, b"tkhd");
        assert_eq!(be_u32(tkhd, 0) & 0x00FF_FFFF, 3); // flags
        assert_eq!(be_u32(tkhd, 20), 2049); // duration = N

        let elst = path(trak, &[b"edts", b"elst"]);
        assert_eq!(be_u32(elst, 4), 1); // entry_count
        assert_eq!(be_u32(elst, 8), 2049); // segment_duration = N
        assert_eq!(be_u32(elst, 12), 1000); // media_time = D
        assert_eq!((be_u16(elst, 16), be_u16(elst, 18)), (1, 0)); // 速率 1

        let mdia = child(trak, b"mdia");
        let mdhd = child(mdia, b"mdhd");
        assert_eq!(be_u32(mdhd, 12), 48_000); // timescale
        assert_eq!(be_u32(mdhd, 16), 12 * 2048); // duration
        assert_eq!(be_u16(mdhd, 20), LANGUAGE_UND);
        assert_eq!(take::<4>(child(mdia, b"hdlr"), 8), *b"soun");

        let stbl = path(mdia, &[b"minf", b"stbl"]);
        let kinds: Vec<[u8; 4]> = boxes(stbl).into_iter().map(|(kind, _)| kind).collect();
        assert_eq!(kinds, [*b"stsd", *b"stts", *b"stsc", *b"stsz", *b"stco"]);

        let stsd = child(stbl, b"stsd");
        assert_eq!(be_u32(stsd, 4), 1); // entry_count
        let entries = stsd.get(8..).expect("样本项");
        let entry = child(entries, b"ac-4");
        assert_eq!(be_u16(entry, 6), 1); // data_reference_index
        assert_eq!(be_u16(entry, 16), 2); // channelcount（ADR-0006）
        assert_eq!(be_u16(entry, 18), 16); // samplesize
        assert_eq!(be_u32(entry, 24), 48_000 << 16); // samplerate，16.16 定点
        let dac4 = child(entry.get(28..).expect("样本项的子盒"), b"dac4");
        assert_eq!(dac4, hex(EXPECTED_DSI));

        let stts = child(stbl, b"stts");
        assert_eq!((be_u32(stts, 8), be_u32(stts, 12)), (12, 2048));
        let stsc = child(stbl, b"stsc");
        assert_eq!(
            (be_u32(stsc, 8), be_u32(stsc, 12), be_u32(stsc, 16)),
            (1, 12, 1)
        );
        let stsz = child(stbl, b"stsz");
        assert_eq!((be_u32(stsz, 4), be_u32(stsz, 8)), (0, 12));
        for index in 0..12 {
            let at = 12_usize.checked_add(index * 4).expect("偏移不溢出");
            assert_eq!(be_u32(stsz, at), 22, "第 {index} 帧");
        }

        // stco 指向 mdat 内容的起点，mdat 内容就是各帧依次相接。
        let stco = child(stbl, b"stco");
        let offset = usize::try_from(be_u32(stco, 8)).expect("偏移");
        let joined = frames.concat();
        assert_eq!(file.get(offset..), Some(joined.as_slice()));
        assert_eq!(child(&file, b"mdat"), joined.as_slice());
    }

    /// 以下两个向量取自测试外按语法表独立编写的 Python 位级原型，原型同时复现了 `EXPECTED_DSI`。
    const EXPECTED_OBJECT_DSI: [&str; 2] = [
        "20ba01600000001fffffffe00108f900000100410000",
        "20ba01600000001fffffffe00109f90000010081010000",
    ];

    fn object_frames(count: usize) -> Vec<Vec<u8>> {
        use crate::oamd::tests::{at, props};
        use crate::oamd::{OamdBlock, OamdFrame, ObjectGain};
        let oamd = OamdFrame::new(
            0,
            vec![
                OamdBlock::new(0, 0, vec![props(ObjectGain::UNITY, at(0, 0, 0))]).expect("块合法"),
            ],
        )
        .expect("帧合法");
        let spectrum = [LongFrameSpectrum::zero(100)];
        let mut counter = SequenceCounter::FIRST;
        (0..count)
            .map(|_| {
                let frame = crate::frame::write_object_frame(counter, &spectrum, &oamd, 64)
                    .expect("帧应放得下");
                counter = counter.next();
                frame
            })
            .collect()
    }

    #[test]
    fn object_dsi_matches_the_bit_level_derivation() {
        for (objects, expected) in [1, 2].into_iter().zip(EXPECTED_OBJECT_DSI) {
            let dsi = ac4_dsi_v1(StreamConfig::Objects(objects)).expect("DSI 应放得下");
            assert_eq!(dsi, hex(expected), "{objects} 个对象");
            // presentation 条目：presentation_version = 1，pres_bytes 计入可选尾字节。
            let pres_bytes = 7_u8
                .checked_add(u8::try_from(objects).expect("对象数"))
                .expect("不溢出");
            assert_eq!(dsi.get(12..14), Some([1, pres_bytes].as_slice()));
        }
    }

    #[test]
    fn object_track_differs_from_m1_only_in_the_sample_entry() {
        let frames = object_frames(3);
        let edit = EditWindow {
            delay: 3392,
            samples: 1000,
        };
        let file = write_object_mp4(&frames, edit, 1).expect("文件应能写出");
        let stbl = path(&file, &[b"moov", b"trak", b"mdia", b"minf", b"stbl"]);
        assert!(boxes(stbl).iter().all(|(kind, _)| kind != b"stss"));
        let entry = child(child(stbl, b"stsd").get(8..).expect("样本项"), b"ac-4");
        assert_eq!(be_u16(entry, 16), 2); // channelcount（ADR-0006）
        assert_eq!(be_u16(entry, 18), 16); // samplesize
        let dac4 = child(entry.get(28..).expect("样本项的子盒"), b"dac4");
        assert_eq!(dac4, hex(EXPECTED_OBJECT_DSI[0]));
        assert_eq!(child(&file, b"mdat"), frames.concat().as_slice());

        // 换成 M1 的样本条目后，盒的结构相同：M2 的 dac4 不写声道模式和声道组，比 M1 少 6 字节。
        let m1 = write_mp4(&frames, edit).expect("文件应能写出");
        assert_eq!(file.len().checked_add(6), Some(m1.len()));
        assert_eq!(boxes(&m1).len(), boxes(&file).len());
        assert_eq!(child(&m1, b"mdat"), child(&file, b"mdat"));
    }

    #[test]
    fn object_tracks_index_only_independent_frames() {
        use crate::oamd::tests::{at, props};
        use crate::oamd::{OamdBlock, OamdFrame, ObjectGain};
        let spectra = [LongFrameSpectrum::zero(100)];
        let object = props(ObjectGain::UNITY, at(0, 0, 0));
        let mut counter = SequenceCounter::FIRST;
        let mut frames = Vec::new();
        for (offset, factor, ramp) in [(0, 0, 0), (1, 0, 0), (0, 0, 64), (0, 1, 0), (0, 0, 0)] {
            let block = OamdBlock::new(factor, ramp, vec![object]).expect("块合法");
            let oamd = OamdFrame::new(offset, vec![block]).expect("帧合法");
            if !oamd.is_independent() {
                assert_eq!(
                    crate::write_object_frame(SequenceCounter::FIRST, &spectra, &oamd, 64),
                    Err(Error::FirstFrameNeedsPreroll)
                );
            }
            frames.push(crate::write_object_frame(counter, &spectra, &oamd, 64).expect("应可写帧"));
            counter = counter.next();
        }
        let edit = EditWindow {
            delay: 0,
            samples: 1,
        };
        let file = write_object_mp4(&frames, edit, 1).expect("应能封装");
        let stbl = path(&file, &[b"moov", b"trak", b"mdia", b"minf", b"stbl"]);
        assert_eq!(
            child(stbl, b"stss"),
            hex("00000000 00000002 00000001 00000005")
        );
        let offset = be_u32(child(stbl, b"stco"), 8) as usize;
        assert_eq!(file.get(offset..), Some(frames.concat().as_slice()));
        assert_eq!(
            write_object_mp4(frames.get(1..).unwrap(), edit, 1),
            Err(Error::FirstFrameNeedsPreroll)
        );
        frames.truncate(1);
        // 将单对象原型的 TOC 改为 wait_frames = 0 并重新对齐，三个子流均沿用原型。
        let cbr = hex("8008ee620100006ad188c038050060 00062032000020 c88027810c 7c0400");
        assert_eq!(
            write_object_mp4(std::slice::from_ref(&cbr), edit, 1),
            Err(Error::InvalidObjectToc { index: 0 })
        );
        for invalid in [vec![0x80, 0x07], vec![0x80, 0x0f, 0x73], cbr] {
            frames.push(invalid);
            assert_eq!(
                write_object_mp4(&frames, edit, 1),
                Err(Error::InvalidObjectToc { index: 1 })
            );
            frames.pop();
        }
    }

    #[test]
    fn object_tracks_take_one_or_two_objects() {
        let frames = object_frames(1);
        let edit = EditWindow {
            delay: 0,
            samples: 1,
        };
        for objects in [0, 3] {
            assert_eq!(
                write_object_mp4(&frames, edit, objects),
                Err(Error::UnsupportedObjectCount { objects, max: 2 })
            );
        }
        assert!(write_object_mp4(&frames, edit, 2).is_ok());
    }

    #[test]
    fn edit_must_fit_inside_the_media() {
        let frames = silent_frames(2);
        let fits = EditWindow {
            delay: 96,
            samples: 4096 - 96,
        };
        assert!(write_mp4(&frames, fits).is_ok());
        for edit in [
            EditWindow {
                delay: 97,
                samples: 4096 - 96,
            },
            EditWindow {
                delay: 0,
                samples: 0,
            },
            EditWindow {
                delay: u64::MAX,
                samples: 1,
            },
        ] {
            assert_eq!(
                write_mp4(&frames, edit),
                Err(Error::EditOutOfRange {
                    delay: edit.delay,
                    samples: edit.samples,
                    media_samples: 4096,
                })
            );
        }
    }

    #[test]
    fn rejects_empty_tracks() {
        let none: [Vec<u8>; 0] = [];
        assert_eq!(
            write_mp4(
                &none,
                EditWindow {
                    delay: 0,
                    samples: 1
                }
            ),
            Err(Error::EmptyTrack)
        );
    }

    #[test]
    fn rejects_empty_samples_at_their_track_index() {
        let frames = silent_frames(1);
        let frame = frames.first().expect("一帧").as_slice();
        for (samples, index) in [(vec![&[][..]], 0), (vec![frame, &[], frame], 1)] {
            assert_eq!(
                write_mp4(
                    &samples,
                    EditWindow {
                        delay: 0,
                        samples: 1
                    }
                ),
                Err(Error::EmptyRawFrame { index: Some(index) })
            );
        }
    }

    #[test]
    fn mdat_limit_counts_the_header_and_all_samples() {
        let first = usize::try_from(u32::MAX - 9).expect("32 位盒长");
        assert_eq!(mdat_size([first, 1].into_iter()), Ok(u32::MAX));
        assert_eq!(
            mdat_size([first, 2].into_iter()),
            Err(Error::ContainerFieldOverflow { field: "mdat size" })
        );
    }

    #[test]
    fn rejects_delays_beyond_the_signed_media_time() {
        // 2^31 / 2048 + 1 帧，让 D = 2^31 仍落在媒体时长内。
        let frames = vec![[0_u8; 0]; 1_048_577];
        let edit = EditWindow {
            delay: 1 << 31,
            samples: 1,
        };
        assert_eq!(
            write_mp4(&frames, edit),
            Err(Error::ContainerFieldOverflow {
                field: "elst media_time"
            })
        );
    }

    /// 测试外的 Python 位级原型给出的 5.1 `ac4_dsi_v1`，原型同时复现了 `EXPECTED_DSI`。
    const EXPECTED_FIVE_ONE_DSI: &str = "20ba01600000001fffffffe0010ef9000009000011ca02000011c000";

    fn five_one_frames(count: usize) -> Vec<Vec<u8>> {
        let spectra = [100; 6].map(LongFrameSpectrum::zero);
        let mut counter = SequenceCounter::FIRST;
        (0..count)
            .map(|_| {
                let frame =
                    crate::frame::write_five_one_frame(counter, &spectra, 64).expect("帧应放得下");
                counter = counter.next();
                frame
            })
            .collect()
    }

    #[test]
    fn five_one_dsi_matches_the_bit_level_derivation() {
        let dsi = ac4_dsi_v1(StreamConfig::FiveOne).expect("DSI 应放得下");
        assert_eq!(dsi, hex(EXPECTED_FIVE_ONE_DSI));
        // 与 M1 只差 md_compat、声道模式和两处声道组，长度相同。
        assert_eq!(dsi.len(), hex(EXPECTED_DSI).len());
    }

    #[test]
    fn five_one_track_differs_from_m1_only_in_the_dac4_payload() {
        let frames = five_one_frames(3);
        let edit = EditWindow {
            delay: 3392,
            samples: 1000,
        };
        let file = write_five_one_mp4(&frames, edit).expect("文件应能写出");
        let stbl = path(&file, &[b"moov", b"trak", b"mdia", b"minf", b"stbl"]);
        assert!(boxes(stbl).iter().all(|(kind, _)| kind != b"stss"));
        let entry = child(child(stbl, b"stsd").get(8..).expect("样本项"), b"ac-4");
        assert_eq!(be_u16(entry, 16), 2); // channelcount（ADR-0006），六个声道由 dac4 描述
        assert_eq!(be_u16(entry, 18), 16); // samplesize
        let dac4 = child(entry.get(28..).expect("样本项的子盒"), b"dac4");
        assert_eq!(dac4, hex(EXPECTED_FIVE_ONE_DSI));
        assert_eq!(child(&file, b"mdat"), frames.concat().as_slice());

        // 同一组帧按 M1 的样本条目封装：两个 dac4 等长，样本条目的其余字段相同，所以只有 dac4 的内容不同。
        let m1 = write_mp4(&frames, edit).expect("文件应能写出");
        assert_eq!(file.len(), m1.len());
        let start = file
            .windows(4)
            .position(|kind| kind == b"dac4")
            .and_then(|at| at.checked_add(4))
            .expect("文件含 dac4");
        let end = start.checked_add(dac4.len()).expect("不溢出");
        assert_eq!(file.get(..start), m1.get(..start));
        assert_eq!(file.get(end..), m1.get(end..));
        assert_ne!(file.get(start..end), m1.get(start..end));
    }

    /// 以下两个向量取自测试外按附录 E 语法表另写的 Python 位级原型，原型同时复现了 `EXPECTED_DSI` 和
    /// `EXPECTED_OBJECT_DSI`。与单对象 M2 相比，多出核心模式的 4 位和 A-JOC 子流的 8 位。
    const EXPECTED_AJOC_DSI: [(usize, &str); 2] = [
        (1, "20ba01600000001fffffffe0010af90000062008c0400000"),
        (15, "20ba01600000001fffffffe0010af90000062008ce400000"),
    ];

    #[test]
    fn ajoc_dsi_matches_the_bit_level_derivation() {
        for (objects, expected) in EXPECTED_AJOC_DSI {
            let config = StreamConfig::Ajoc {
                downmix: AjocDownmix::Static,
                core_layout: AjocCoreLayout::Five,
                objects,
                lfe: false,
                rate: RateControl::Fixed,
                md_compat: 1,
            };
            let dsi = ac4_dsi_v1(config).expect("DSI 应放得下");
            assert_eq!(dsi, hex(expected), "{objects} 个对象");
            assert_eq!(dsi.get(12..14), Some([1, 10].as_slice()));
        }
    }

    /// ADR-0009 复测用 GPAC 26.02 封装 26 帧动态 SIMPLE 码流，再按表 E.11 只把 presentation DSI 改为
    /// `b_presentation_core_differs = 1`、`b_presentation_core_channel_coded = 0`
    /// （docs/verification/m4-controls-6a9f915.json 中 `dynamic_core_dsi` 的变体 1，DRP 实解）。
    const REMUXED_DYNAMIC_DSI: &str = "20ba01000000001fffffffe0010af90000048022401000c0";

    /// 本写法与重封装对照只差两处既有取值：第 3 字节含 `bit_rate_mode = 3`（ADR-0003 第 8 条），可选尾字节全为 0。
    /// presentation DSI 的其余位逐位相同，包括 `b_static_dmx = 0`、`n_dmx_objects_minus1 = 4` 和
    /// `n_umx_objects_minus1 = 0`。15 个对象只改变 `n_umx_objects_minus1` 所在的两个字节。
    #[test]
    fn dynamic_ajoc_dsi_matches_the_remuxed_control() {
        let dynamic = |objects| {
            ac4_dsi_v1(StreamConfig::Ajoc {
                downmix: AjocDownmix::Dynamic,
                core_layout: AjocCoreLayout::Five,
                objects,
                lfe: false,
                rate: RateControl::Fixed,
                md_compat: 1,
            })
            .expect("DSI 应放得下")
        };
        let mut expected = hex(REMUXED_DYNAMIC_DSI);
        *expected.get_mut(3).expect("bit_rate_mode 所在字节") = 0x60;
        *expected.last_mut().expect("可选尾字节") = 0;
        let one = dynamic(1);
        assert_eq!(one, expected);
        let fifteen = dynamic(15);
        let differing: Vec<usize> = one
            .iter()
            .zip(&fifteen)
            .enumerate()
            .filter_map(|(index, (a, b))| (a != b).then_some(index))
            .collect();
        assert_eq!(differing, [20, 21]);
        assert_eq!(fifteen.get(20..22), Some([0x43, 0x90].as_slice()));
    }

    /// 轨道按声明的核心写法逐样本核对：动态轨接受动态帧，按帧标志写 `stss`；样本的核心写法与轨道不同时，
    /// 报告首个不符的样本。
    #[cfg(feature = "ajoc-tables")]
    #[test]
    fn ajoc_mux_checks_the_declared_core() {
        use crate::frame::{AJOC_CORE_CHANNELS, AJOC_PARAMETER_BANDS, write_ajoc_frame};
        use crate::oamd::tests::{at, props};
        use crate::oamd::{OamdBlock, OamdFrame, ObjectGain};
        let core = [100; AJOC_CORE_CHANNELS].map(LongFrameSpectrum::zero);
        let dry = [[[50; AJOC_PARAMETER_BANDS]; AJOC_CORE_CHANNELS]];
        let object = props(ObjectGain::UNITY, at(31, 0, 0));
        let frame = |counter: SequenceCounter, downmix, offset| {
            let oamd = OamdFrame::new(
                offset,
                vec![OamdBlock::new(0, 0, vec![object]).expect("块合法")],
            )
            .expect("帧合法");
            write_ajoc_frame(counter, downmix, &core, &dry, &oamd, 256).expect("帧应放得下")
        };
        let mut counter = SequenceCounter::FIRST;
        let mut frames = Vec::new();
        for offset in [0, 1, 0] {
            frames.push(frame(counter, AjocDownmix::Dynamic, offset));
            counter = counter.next();
        }
        let edit = EditWindow {
            delay: 3392,
            samples: 1000,
        };
        let file = write_ajoc_mp4(
            &frames,
            edit,
            AjocDownmix::Dynamic,
            1,
            false,
            RateControl::Fixed,
        )
        .expect("文件应能写出");
        let stbl = path(&file, &[b"moov", b"trak", b"mdia", b"minf", b"stbl"]);
        assert_eq!(
            child(stbl, b"stss").get(4..),
            Some([0, 0, 0, 2, 0, 0, 0, 1, 0, 0, 0, 3].as_slice())
        );
        let entry = child(child(stbl, b"stsd").get(8..).expect("样本项"), b"ac-4");
        let dac4 = child(entry.get(28..).expect("样本项的子盒"), b"dac4");
        let declared = ac4_dsi_v1(StreamConfig::Ajoc {
            downmix: AjocDownmix::Dynamic,
            core_layout: AjocCoreLayout::Five,
            objects: 1,
            lfe: false,
            rate: RateControl::Fixed,
            md_compat: 1,
        })
        .expect("DSI 应放得下");
        assert_eq!(dac4, declared);
        assert_eq!(
            write_ajoc_mp4(
                &frames,
                edit,
                AjocDownmix::Static,
                1,
                false,
                RateControl::Fixed
            ),
            Err(Error::AjocTrackDownmixMismatch {
                index: 0,
                expected: AjocDownmix::Static,
                found: AjocDownmix::Dynamic,
            })
        );
        if let Some(last) = frames.last_mut() {
            *last = frame(SequenceCounter::FIRST.next().next(), AjocDownmix::Static, 0);
        }
        assert_eq!(
            write_ajoc_mp4(
                &frames,
                edit,
                AjocDownmix::Dynamic,
                1,
                false,
                RateControl::Fixed
            ),
            Err(Error::AjocTrackDownmixMismatch {
                index: 2,
                expected: AjocDownmix::Dynamic,
                found: AjocDownmix::Static,
            })
        );
    }

    /// 静态轨至多 15 个上混对象，动态轨至多 20 个（ADR-0018 第 1 条），在读样本之前报告。
    #[test]
    fn ajoc_tracks_take_up_to_the_core_limit() {
        let frames = silent_frames(1);
        let edit = EditWindow {
            delay: 0,
            samples: 1,
        };
        for (downmix, max) in [(AjocDownmix::Static, 15), (AjocDownmix::Dynamic, 20)] {
            for objects in [0, max + 1] {
                assert_eq!(
                    write_ajoc_mp4(&frames, edit, downmix, objects, false, RateControl::Fixed),
                    Err(Error::UnsupportedObjectCount { objects, max })
                );
            }
        }
    }

    /// 16–20 个上混对象只改变子流 DSI 中 6 位的 `n_umx_objects_minus1`，`md_compat` 只改变 presentation DSI 中的 3 位，
    /// dac4 长度不变；LFE 不改变 dac4（`TS103190-2:v1.3.1:E.10.2`、`TS103190-2:v1.3.1:E.11.2`，ADR-0018 第 2、3 条）。
    /// 两个字段的位置按表 E.6、E.10 和 E.11 的字段顺序数出：md_compat 紧接第 112 位起的 5 位 presentation_config_v1，
    /// `n_umx_objects_minus1` 从第 164 位起，与单对象写法的其余位逐位相同。
    #[test]
    fn dynamic_ajoc_dsi_signals_up_to_twenty_objects() {
        let bits =
            |bytes: &[u8]| -> String { bytes.iter().map(|byte| format!("{byte:08b}")).collect() };
        let dsi = |objects, lfe, md_compat| {
            ac4_dsi_v1(StreamConfig::Ajoc {
                downmix: AjocDownmix::Dynamic,
                core_layout: AjocCoreLayout::Five,
                objects,
                lfe,
                rate: RateControl::Fixed,
                md_compat,
            })
            .expect("DSI 应放得下")
        };
        let one = bits(&dsi(1, false, 1));
        assert_eq!(one.get(112..120), Some("11111001"));
        assert_eq!(one.get(164..170), Some("000000"));
        for (objects, levels) in [
            (15, &[1, 2, 3, 4, 7][..]),
            (16, &[3, 4, 7]),
            (17, &[3, 4, 7]),
            (18, &[4, 7]),
            (20, &[4, 7]),
        ] {
            for &md_compat in levels {
                for lfe in [false, true] {
                    let mut expected = one.clone();
                    expected.replace_range(117..120, &format!("{md_compat:03b}"));
                    expected.replace_range(164..170, &format!("{:06b}", objects - 1));
                    assert_eq!(
                        bits(&dsi(objects, lfe, md_compat)),
                        expected,
                        "{objects} 个对象，md_compat {md_compat}，LFE {lfe}"
                    );
                }
            }
        }
    }

    /// 动态轨按首样本 TOC 的 `md_compat` 写 dac4，其余样本须相同（ADR-0018 第 3 条）。20 个上混对象缺省写 7，
    /// 指定 4 时写 4；声明的对象数须与样本相同。
    #[cfg(feature = "ajoc-tables")]
    #[test]
    fn ajoc_mux_takes_md_compat_from_the_first_sample() {
        use crate::frame::{
            AJOC_CORE_CHANNELS, AJOC_PARAMETER_BANDS, AjocDryMatrix, DynamicCore, FrameLinks,
            MdCompat, write_linked_dynamic_ajoc_frame,
        };
        use crate::oamd::tests::{at, props};
        use crate::oamd::{OamdBlock, OamdFrame, ObjectGain};
        let core = [100; AJOC_CORE_CHANNELS].map(LongFrameSpectrum::zero);
        let dry = vec![[[50; AJOC_PARAMETER_BANDS]; AJOC_CORE_CHANNELS]; 20];
        let object = props(ObjectGain::UNITY, at(31, 0, 0));
        let oamd = OamdFrame::new(
            0,
            vec![OamdBlock::new(0, 0, vec![object; 20]).expect("块合法")],
        )
        .expect("帧合法");
        let frames = |levels: &[MdCompat]| -> Vec<Vec<u8>> {
            let mut counter = SequenceCounter::FIRST;
            levels
                .iter()
                .map(|&md_compat| {
                    let frame = write_linked_dynamic_ajoc_frame(
                        counter,
                        DynamicCore {
                            spectra: &core,
                            aspx: None,
                            lfe: None,
                        },
                        AjocDryMatrix::dense(&dry),
                        &oamd,
                        2048,
                        FrameLinks::NONE,
                        md_compat,
                    )
                    .expect("帧应放得下");
                    counter = counter.next();
                    frame
                })
                .collect()
        };
        let edit = EditWindow {
            delay: 3392,
            samples: 1000,
        };
        let mux = |frames: &[Vec<u8>], objects| {
            write_ajoc_mp4(
                frames,
                edit,
                AjocDownmix::Dynamic,
                objects,
                false,
                RateControl::Fixed,
            )
        };
        for (md_compat, written) in [(MdCompat::Minimum, 7), (MdCompat::Level(4), 4)] {
            let file = mux(&frames(&[md_compat; 3]), 20).expect("文件应能写出");
            let stbl = path(&file, &[b"moov", b"trak", b"mdia", b"minf", b"stbl"]);
            let entry = child(child(stbl, b"stsd").get(8..).expect("样本项"), b"ac-4");
            let dac4 = child(entry.get(28..).expect("样本项的子盒"), b"dac4");
            let declared = ac4_dsi_v1(StreamConfig::Ajoc {
                downmix: AjocDownmix::Dynamic,
                core_layout: AjocCoreLayout::Five,
                objects: 20,
                lfe: false,
                rate: RateControl::Fixed,
                md_compat: written,
            })
            .expect("DSI 应放得下");
            assert_eq!(dac4, declared);
        }
        let mixed = frames(&[MdCompat::Level(4), MdCompat::Level(4), MdCompat::Minimum]);
        assert_eq!(
            mux(&mixed, 20),
            Err(Error::AjocTrackMdCompatMismatch {
                index: 2,
                expected: 4,
                found: 7,
            })
        );
        assert_eq!(
            mux(&mixed, 19),
            Err(Error::AjocTrackObjectCountMismatch {
                index: 0,
                expected: 19,
                found: 20,
            })
        );
    }

    #[cfg(feature = "ajoc-tables")]
    #[test]
    fn aspx_dependencies_begin_at_the_latest_sync_sample() {
        use crate::oamd::tests::{at, props};
        use crate::{
            AspxEnvelope, OamdBlock, OamdFrame, ObjectGain, write_ajoc_frame, write_aspx_ajoc_frame,
        };

        let core = [100; crate::AJOC_CORE_CHANNELS].map(LongFrameSpectrum::zero);
        let dry = [[[60; crate::AJOC_PARAMETER_BANDS]; crate::AJOC_CORE_CHANNELS]];
        let object = props(ObjectGain::UNITY, at(31, 0, 0));
        let envelopes = [AspxEnvelope::new(0, 29).unwrap(); crate::AJOC_CORE_CHANNELS];
        let simple_i = (false, 0);
        let simple_dep = (false, 1);
        let aspx_i = (true, 0);
        let aspx_dep = (true, 1);
        let mux = |modes: &[(bool, u8)]| {
            let mut frames = Vec::new();
            let mut seq = SequenceCounter::FIRST;
            for &(aspx, offset) in modes {
                let metadata = OamdFrame::new(offset, vec![OamdBlock::new(0, 0, vec![object])?])?;
                frames.push(if aspx {
                    write_aspx_ajoc_frame(seq, &core, &envelopes, &dry, &metadata, 1024)?
                } else {
                    write_ajoc_frame(seq, AjocDownmix::Dynamic, &core, &dry, &metadata, 1024)?
                });
                seq = seq.next();
            }
            write_ajoc_mp4(
                &frames,
                EditWindow {
                    delay: 0,
                    samples: 1,
                },
                AjocDownmix::Dynamic,
                1,
                false,
                RateControl::Fixed,
            )
        };
        assert_eq!(
            mux(&[simple_i, aspx_dep]),
            Err(Error::AjocTrackMissingAspxConfig { index: 1 })
        );
        assert_eq!(
            mux(&[aspx_i, simple_i, aspx_dep]),
            Err(Error::AjocTrackMissingAspxConfig { index: 2 })
        );
        let file = mux(&[simple_i, aspx_i, simple_dep, aspx_dep]).unwrap();
        let stbl = path(&file, &[b"moov", b"trak", b"mdia", b"minf", b"stbl"]);
        assert_eq!(
            child(stbl, b"stss").get(4..),
            Some([0, 0, 0, 2, 0, 0, 0, 1, 0, 0, 0, 2].as_slice())
        );
    }

    /// ADR-0010 第 3 条：轨道声明是否含 LFE，逐样本核对 TOC 的 `b_lfe`；`dac4` 只描述全带拓扑，不随 LFE 改变。
    #[cfg(feature = "ajoc-tables")]
    #[test]
    fn lfe_tracks_check_every_sample_and_keep_the_dsi() {
        use crate::oamd::tests::{at, props};
        use crate::{
            AjocDryMatrix, DynamicCore, OamdBlock, OamdFrame, ObjectGain, write_dynamic_ajoc_frame,
        };

        let core = [100; crate::AJOC_CORE_CHANNELS].map(LongFrameSpectrum::zero);
        let lfe = LongFrameSpectrum::zero(121);
        let dry = [[[60; crate::AJOC_PARAMETER_BANDS]; crate::AJOC_CORE_CHANNELS]];
        let metadata = OamdFrame::new(
            0,
            vec![OamdBlock::new(0, 0, vec![props(ObjectGain::UNITY, at(31, 0, 0))]).unwrap()],
        )
        .unwrap();
        let frame = |counter, with_lfe: bool| {
            let core = DynamicCore {
                spectra: &core,
                aspx: None,
                lfe: with_lfe.then_some(&lfe),
            };
            write_dynamic_ajoc_frame(counter, core, AjocDryMatrix::dense(&dry), &metadata, 1024)
                .unwrap()
        };
        let second = SequenceCounter::FIRST.next();
        let with = [frame(SequenceCounter::FIRST, true), frame(second, true)];
        let without = [frame(SequenceCounter::FIRST, false), frame(second, false)];
        let edit = EditWindow {
            delay: 0,
            samples: 1,
        };
        let dac4 = |file: &[u8]| {
            let stbl = path(file, &[b"moov", b"trak", b"mdia", b"minf", b"stbl"]);
            let entry = child(child(stbl, b"stsd").get(8..).expect("样本项"), b"ac-4");
            child(entry.get(28..).expect("样本项的子盒"), b"dac4").to_vec()
        };
        let lfe_file = write_ajoc_mp4(
            &with,
            edit,
            AjocDownmix::Dynamic,
            1,
            true,
            RateControl::Fixed,
        )
        .unwrap();
        let plain_file = write_ajoc_mp4(
            &without,
            edit,
            AjocDownmix::Dynamic,
            1,
            false,
            RateControl::Fixed,
        )
        .unwrap();
        assert_eq!(dac4(&lfe_file), dac4(&plain_file));
        let [first_with, _] = &with;
        let [_, second_without] = &without;
        assert_eq!(
            write_ajoc_mp4(
                &[first_with, second_without],
                edit,
                AjocDownmix::Dynamic,
                1,
                true,
                RateControl::Fixed
            ),
            Err(Error::AjocTrackLfeMismatch {
                index: 1,
                expected: true,
                found: false
            })
        );
        assert_eq!(
            write_ajoc_mp4(
                &with,
                edit,
                AjocDownmix::Dynamic,
                1,
                false,
                RateControl::Fixed
            ),
            Err(Error::AjocTrackLfeMismatch {
                index: 0,
                expected: false,
                found: true
            })
        );
        assert_eq!(
            write_ajoc_mp4(
                &with,
                edit,
                AjocDownmix::Static,
                1,
                true,
                RateControl::Fixed
            ),
            Err(Error::LfeNeedsDynamicCore)
        );
    }

    /// ADR-0011 第 4 条：恒定码率轨道逐样本核对 `wait_frames = 0` 和帧长，`dac4` 只在码率字段上不同：
    /// `bit_rate_mode = 1`、目标码率和覆盖有限样本平均值的精度。
    #[cfg(feature = "ajoc-tables")]
    #[test]
    fn constant_rate_tracks_check_sizes_and_declare_the_bit_rate() {
        use crate::oamd::tests::{at, props};
        use crate::{
            AjocDryMatrix, ConstantBitRate, DynamicCore, OamdBlock, OamdFrame, ObjectGain,
            write_constant_rate_ajoc_frame, write_dynamic_ajoc_frame,
        };

        let spectra = [100; crate::AJOC_CORE_CHANNELS].map(LongFrameSpectrum::zero);
        let core = DynamicCore {
            spectra: &spectra,
            aspx: None,
            lfe: None,
        };
        let dry = [[[60; crate::AJOC_PARAMETER_BANDS]; crate::AJOC_CORE_CHANNELS]];
        let metadata = OamdFrame::new(
            0,
            vec![OamdBlock::new(0, 0, vec![props(ObjectGain::UNITY, at(31, 0, 0))]).unwrap()],
        )
        .unwrap();
        let counters = [
            SequenceCounter::FIRST,
            SequenceCounter::FIRST.next(),
            SequenceCounter::FIRST.next().next(),
        ];
        let rate = ConstantBitRate::new(256_000).unwrap();
        let padded = |counter, bytes| {
            write_constant_rate_ajoc_frame(
                counter,
                core,
                AjocDryMatrix::dense(&dry),
                &metadata,
                bytes,
            )
            .unwrap()
        };
        let cbr: Vec<_> = counters
            .iter()
            .zip(0..)
            .map(|(&counter, k)| padded(counter, rate.frame_bytes(k).unwrap()))
            .collect();
        assert_eq!(
            cbr.iter().map(Vec::len).collect::<Vec<_>>(),
            [1365, 1365, 1366]
        );
        let fixed: Vec<_> = counters
            .iter()
            .map(|&counter| {
                write_dynamic_ajoc_frame(counter, core, AjocDryMatrix::dense(&dry), &metadata, 1024)
                    .unwrap()
            })
            .collect();
        let edit = EditWindow {
            delay: 0,
            samples: 1,
        };
        let constant = RateControl::Constant(rate);
        let dynamic = AjocDownmix::Dynamic;
        let cbr_file = write_ajoc_mp4(&cbr, edit, dynamic, 1, false, constant).unwrap();
        let fixed_file =
            write_ajoc_mp4(&fixed, edit, dynamic, 1, false, RateControl::Fixed).unwrap();
        let dac4_bits = |file: &[u8]| {
            let stbl = path(file, &[b"moov", b"trak", b"mdia", b"minf", b"stbl"]);
            let entry = child(child(stbl, b"stsd").get(8..).expect("样本项"), b"ac-4");
            let dac4 = child(entry.get(28..).expect("样本项的子盒"), b"dac4");
            dac4.iter()
                .map(|byte| format!("{byte:08b}"))
                .collect::<String>()
        };
        let (cbr_bits, fixed_bits) = (dac4_bits(&cbr_file), dac4_bits(&fixed_file));
        // ac4_bitrate_dsi 在 ac4_dsi_v1 的第 25 位起：2 位模式、32 位码率、32 位精度。
        assert_eq!(cbr_bits.get(..25), fixed_bits.get(..25));
        assert_eq!(fixed_bits.get(25..27), Some("11"));
        assert_eq!(cbr_bits.get(25..27), Some("01"));
        assert_eq!(
            cbr_bits.get(27..59),
            Some(format!("{:032b}", 256_000).as_str())
        );
        assert_eq!(cbr_bits.get(59..91), Some(format!("{:032b}", 125).as_str()));
        assert_eq!(cbr_bits.get(91..), fixed_bits.get(91..));
        assert_eq!(
            write_ajoc_mp4(&cbr, edit, dynamic, 1, false, RateControl::Fixed),
            Err(Error::AjocTrackRateMismatch {
                index: 0,
                expected: false,
                found: true
            })
        );
        assert_eq!(
            write_ajoc_mp4(&fixed, edit, dynamic, 1, false, constant),
            Err(Error::AjocTrackRateMismatch {
                index: 0,
                expected: true,
                found: false
            })
        );
        let slower = RateControl::Constant(ConstantBitRate::new(128_000).unwrap());
        assert_eq!(
            write_ajoc_mp4(&cbr, edit, dynamic, 1, false, slower),
            Err(Error::AjocTrackFrameSizeMismatch {
                index: 0,
                expected: 682,
                found: 1365
            })
        );
        let [first, second, _] = counters;
        let uneven = [padded(first, 1365), padded(second, 1366)];
        assert_eq!(
            write_ajoc_mp4(&uneven, edit, dynamic, 1, false, constant),
            Err(Error::AjocTrackFrameSizeMismatch {
                index: 1,
                expected: 1365,
                found: 1366
            })
        );
        assert_eq!(
            write_ajoc_mp4(&cbr, edit, AjocDownmix::Static, 1, false, constant),
            Err(Error::ConstantRateNeedsDynamicCore)
        );
    }

    #[test]
    fn ajoc_mux_checks_the_toc_even_without_codebooks() {
        // 取自 90 字节旧版单对象帧的 TOC。音频子流 74 字节，其中 audio_size 为 70 字节。
        let mut frame = hex("80077310080002d2e048825003 008c");
        frame.extend([0; 70]);
        frame.extend(hex("0020 7c0400"));
        let edit = EditWindow {
            delay: 0,
            samples: 1,
        };
        assert!(
            write_ajoc_mp4(
                &[&frame],
                edit,
                AjocDownmix::Static,
                1,
                false,
                RateControl::Fixed
            )
            .is_ok()
        );
        assert_eq!(
            write_ajoc_mp4(
                &[&frame],
                edit,
                AjocDownmix::Static,
                15,
                false,
                RateControl::Fixed
            ),
            Err(Error::AjocTrackObjectCountMismatch {
                index: 0,
                expected: 15,
                found: 1
            })
        );
        for length in [3, 10, 12, 89] {
            assert_eq!(
                write_ajoc_mp4(
                    &[frame.get(..length).expect("截断")],
                    edit,
                    AjocDownmix::Static,
                    1,
                    false,
                    RateControl::Fixed
                ),
                Err(Error::InvalidObjectToc { index: 0 })
            );
        }
        assert_eq!(
            write_ajoc_mp4(
                &silent_frames(1),
                edit,
                AjocDownmix::Static,
                1,
                false,
                RateControl::Fixed
            ),
            Err(Error::InvalidObjectToc { index: 0 })
        );
        let mut other = frame.clone();
        *other.get_mut(7).expect("布局字段") ^= 1; // 改变 b_lfe
        assert_eq!(
            write_ajoc_mp4(
                &[frame, other],
                edit,
                AjocDownmix::Static,
                1,
                false,
                RateControl::Fixed
            ),
            Err(Error::InvalidObjectToc { index: 1 })
        );
    }

    #[cfg(feature = "ajoc-tables")]
    #[test]
    fn ajoc_mux_rejects_a_later_change_in_upmix_count() {
        use crate::frame::{AJOC_PARAMETER_BANDS, write_ajoc_frame};
        use crate::oamd::tests::{at, props};
        use crate::oamd::{OamdBlock, OamdFrame, ObjectGain};
        let core = [100; 5].map(LongFrameSpectrum::zero);
        let row = [[50; AJOC_PARAMETER_BANDS]; 5];
        let object = props(ObjectGain::UNITY, at(31, 0, 0));
        let mut frames = Vec::new();
        for count in [1, 15] {
            let oamd = OamdFrame::new(0, vec![OamdBlock::new(0, 0, vec![object; count]).unwrap()])
                .unwrap();
            let counter = if frames.is_empty() {
                SequenceCounter::FIRST
            } else {
                SequenceCounter::FIRST.next()
            };
            frames.push(
                write_ajoc_frame(
                    counter,
                    AjocDownmix::Static,
                    &core,
                    &vec![row; count],
                    &oamd,
                    8192,
                )
                .unwrap(),
            );
        }
        let edit = EditWindow {
            delay: 0,
            samples: 1,
        };
        assert_eq!(
            write_ajoc_mp4(
                &frames,
                edit,
                AjocDownmix::Static,
                1,
                false,
                RateControl::Fixed
            ),
            Err(Error::AjocTrackObjectCountMismatch {
                index: 1,
                expected: 1,
                found: 15
            })
        );
        assert!(
            write_ajoc_mp4(
                frames.get(1..).unwrap(),
                edit,
                AjocDownmix::Static,
                15,
                false,
                RateControl::Fixed
            )
            .is_ok()
        );
    }

    /// 混有依赖帧时只列出独立帧，首帧依赖前帧时报错。
    #[cfg(feature = "ajoc-tables")]
    #[test]
    fn ajoc_tracks_index_only_independent_frames() {
        use crate::frame::{AJOC_CORE_CHANNELS, AJOC_PARAMETER_BANDS, write_ajoc_frame};
        use crate::oamd::tests::{at, props};
        use crate::oamd::{OamdBlock, OamdFrame, ObjectGain};
        let core = [100; AJOC_CORE_CHANNELS].map(LongFrameSpectrum::zero);
        let dry = [[[50; AJOC_PARAMETER_BANDS]; AJOC_CORE_CHANNELS]];
        let object = props(ObjectGain::UNITY, at(0, 0, 0));
        let mut counter = SequenceCounter::FIRST;
        let mut frames = Vec::new();
        for offset in [0, 1, 0] {
            let oamd = OamdFrame::new(
                offset,
                vec![OamdBlock::new(0, 0, vec![object]).expect("块合法")],
            )
            .expect("帧合法");
            frames.push(
                write_ajoc_frame(counter, AjocDownmix::Static, &core, &dry, &oamd, 256)
                    .expect("帧应放得下"),
            );
            counter = counter.next();
        }
        let edit = EditWindow {
            delay: 3392,
            samples: 1000,
        };
        let file = write_ajoc_mp4(
            &frames,
            edit,
            AjocDownmix::Static,
            1,
            false,
            RateControl::Fixed,
        )
        .expect("文件应能写出");
        let stbl = path(&file, &[b"moov", b"trak", b"mdia", b"minf", b"stbl"]);
        let stss = child(stbl, b"stss");
        // entry_count = 2，样本序号 1 和 3。
        assert_eq!(
            stss.get(4..),
            Some([0, 0, 0, 2, 0, 0, 0, 1, 0, 0, 0, 3].as_slice())
        );
        let entry = child(child(stbl, b"stsd").get(8..).expect("样本项"), b"ac-4");
        let dac4 = child(entry.get(28..).expect("样本项的子盒"), b"dac4");
        assert_eq!(dac4, hex(EXPECTED_AJOC_DSI[0].1));
        let short = EditWindow {
            delay: 0,
            samples: 1000,
        };
        assert_eq!(
            write_ajoc_mp4(
                frames.get(1..).expect("后两帧"),
                short,
                AjocDownmix::Static,
                1,
                false,
                RateControl::Fixed
            ),
            Err(Error::FirstFrameNeedsPreroll)
        );
    }
}
