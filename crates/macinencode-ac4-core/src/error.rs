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
        }
    }
}

impl core::error::Error for Error {}
