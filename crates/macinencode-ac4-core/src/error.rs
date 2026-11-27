//! 结构化错误。
//!
//! 所有公共入口返回同一个 [`Error`]，变体携带定位问题所需的位数、位宽或取值。

use core::fmt;

/// 本 crate 的统一结果类型。
pub type Result<T> = core::result::Result<T, Error>;

/// 码流写出中的结构化错误。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
    /// 字节上限换算成位数时溢出。
    CapacityTooLarge { limit_bytes: usize },
    /// 写入后的总位数会超过上限。位计数本身溢出时，`required_bits` 取 `usize::MAX`。
    CapacityExceeded {
        limit_bits: usize,
        required_bits: usize,
    },
    /// 字段位宽超过 64。
    BitWidthTooLarge { width: u32 },
    /// 取值无法用给定位宽表示。
    ValueTooWide { value: u64, width: u32 },
    /// `variable_bits()` 的分组位宽不在 `1..=32` 内。
    InvalidVariableBitsWidth { n_bits: u32 },
    /// 收尾时写入位置不在字节边界上。
    NotByteAligned { bit_len: usize },
    /// `sequence_counter` 超过 1020（`TS103190-1:v1.4.1:4.3.3.2.2`）。
    SequenceCounterOutOfRange { value: u16 },
    /// 原始帧没有数据。MP4 中的 `index` 是样本在轨道中的序号，从 0 起算。
    EmptyRawFrame { index: Option<usize> },
    /// 原始帧的字节数超出同步帧 `frame_size` 的 24 位上限（`TS103190-1:v1.4.1:G.3.2`）。
    SyncFrameTooLarge { bytes: usize },
    /// MP4 轨道没有任何帧。
    EmptyTrack,
    /// 编辑列表的呈现区间 `[delay, delay + samples)` 为空，或超出媒体时长 `media_samples`。
    EditOutOfRange {
        delay: u64,
        samples: u64,
        media_samples: u64,
    },
    /// MP4 字段放不下这个数值；`field` 是字段名。
    ContainerFieldOverflow { field: &'static str },
    /// 无法为封装结果预留所需字节数。
    OutputAllocationFailed { bytes: usize },
    /// 输入 PCM 采样不是有限值。`sample` 是采样在输入中的序号，从 0 起算。
    NonFiniteSample { sample: u64 },
    /// 谱线不是有限值。`line` 是谱线序号，从 0 起算。
    NonFiniteSpectralLine { line: usize },
    /// 在比例因子 `scale_factor` 下，谱线 `line` 的量化值绝对值会超过 8191（`TS103190-1:v1.4.1:5.1.3.1`）。
    QuantizedLineOutOfRange { line: usize, scale_factor: u8 },
    /// OAMD 字段取值超出可编码范围；`field` 是字段名（`TS103190-2:v1.3.1:6.2.8`）。
    OamdFieldOutOfRange { field: &'static str, value: i64 },
    /// 第 `block` 个更新块（从 0 起算）的偏移因子没有大于前一块。
    OamdBlocksOutOfOrder { block: usize },
    /// 第 `block` 个更新块的对象数为 `found`，与其余块的 `expected` 不同。
    OamdObjectCountMismatch {
        block: usize,
        expected: usize,
        found: usize,
    },
    /// 直接编码对象的子集 M2 只支持 1 或 2 个对象（ADR-0004 第 1 条）。
    UnsupportedObjectCount { objects: usize },
    /// 音频子流数与 OAMD 每块的对象数不同。
    ObjectSubstreamMismatch {
        substreams: usize,
        oamd_objects: usize,
    },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::CapacityTooLarge { limit_bytes } => {
                write!(
                    f,
                    "a limit of {limit_bytes} bytes cannot be counted in bits"
                )
            }
            Self::CapacityExceeded {
                limit_bits,
                required_bits,
            } => write!(
                f,
                "writing needs {required_bits} bits, but the limit is {limit_bits} bits"
            ),
            Self::BitWidthTooLarge { width } => write!(f, "bit width {width} exceeds 64"),
            Self::ValueTooWide { value, width } => {
                write!(f, "value {value} does not fit in {width} bits")
            }
            Self::InvalidVariableBitsWidth { n_bits } => {
                write!(f, "variable_bits group width {n_bits} is outside 1..=32")
            }
            Self::NotByteAligned { bit_len } => {
                write!(
                    f,
                    "{bit_len} bits written, which is not a whole number of bytes"
                )
            }
            Self::SequenceCounterOutOfRange { value } => {
                write!(f, "sequence_counter {value} exceeds 1020")
            }
            Self::EmptyRawFrame { index: Some(index) } => {
                write!(f, "MP4 sample {index} contains an empty raw frame")
            }
            Self::EmptyRawFrame { index: None } => write!(f, "the raw frame is empty"),
            Self::SyncFrameTooLarge { bytes } => write!(
                f,
                "a raw frame of {bytes} bytes exceeds the 24-bit sync frame size"
            ),
            Self::EmptyTrack => write!(f, "an MP4 track needs at least one frame"),
            Self::EditOutOfRange {
                delay,
                samples,
                media_samples,
            } => write!(
                f,
                "the edit [{delay}, {delay} + {samples}) is empty or exceeds {media_samples} media samples"
            ),
            Self::ContainerFieldOverflow { field } => {
                write!(f, "the MP4 field {field} cannot hold the value")
            }
            Self::OutputAllocationFailed { bytes } => {
                write!(f, "cannot reserve {bytes} bytes for the output")
            }
            Self::NonFiniteSample { sample } => write!(f, "input sample {sample} is not finite"),
            Self::NonFiniteSpectralLine { line } => {
                write!(f, "spectral line {line} is not finite")
            }
            Self::QuantizedLineOutOfRange { line, scale_factor } => write!(
                f,
                "spectral line {line} needs a quantized magnitude above 8191 at scale factor {scale_factor}"
            ),
            Self::OamdFieldOutOfRange { field, value } => {
                write!(f, "the OAMD field {field} cannot hold {value}")
            }
            Self::OamdBlocksOutOfOrder { block } => write!(
                f,
                "OAMD block {block} does not start after the previous block"
            ),
            Self::OamdObjectCountMismatch {
                block,
                expected,
                found,
            } => write!(
                f,
                "OAMD block {block} describes {found} objects instead of {expected}"
            ),
            Self::UnsupportedObjectCount { objects } => {
                write!(f, "{objects} objects are outside the supported 1 or 2")
            }
            Self::ObjectSubstreamMismatch {
                substreams,
                oamd_objects,
            } => write!(
                f,
                "{substreams} object substreams do not match {oamd_objects} objects in the OAMD"
            ),
        }
    }
}

impl core::error::Error for Error {}
