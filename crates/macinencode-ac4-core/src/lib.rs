//! 实验性 AC-4 编码核心。
//!
//! 当前只提供语法写出所需的基础构件，尚不能生成 AC-4 码流，也没有编码 API。公共 API 不作稳定性承诺。
//!
//! - [`bits`]：高位在前、有字节上限的 bit writer，含 `variable_bits()` 和字节对齐。
//! - [`crc`]：`ac4_syncframe` 的 16 位 CRC。
//! - [`error`]：结构化错误。
//!
//! 对象聚类属于可选的上游场景处理，不是编码器的前置依赖。

#![forbid(unsafe_code)]

pub mod bits;
pub mod crc;
pub mod error;

pub use bits::BitWriter;
pub use crc::Crc16;
pub use error::{Error, Result};
