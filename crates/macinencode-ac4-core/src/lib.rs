//! 实验性 AC-4 编码核心。
//!
//! 当前能写出 ADR-0003 中 M1 配置的帧语法，以及同步帧和 MP4 两种封装，并提供与解码器 IMDCT 配对的长帧 MDCT。
//! ADR-0004 的 M2 配置另有直接编码对象的帧语法和 OAMD 子流，ADR-0005 另有声道式 5.1 的帧语法。
//! 开启 `spec-tables` feature 后，还能用统一的比例因子把长帧谱线量化并做 Huffman 编码，并由 `encoder` 模块把
//! 48 kHz 单声道 PCM 编成 M1 码流，由 `object_encoder` 模块把 1 或 2 个对象编成 M2 码流，由 `five_one_encoder`
//! 模块把六路 PCM 编成声道式 5.1 码流。两项码表 feature 同时开启时，`ajoc_encoder` 模块把 1–15 个对象编成
//! ADR-0008 的受限 A-JOC 码流：静态 5.0 核心加只有 dry 子矩阵的上混参数；同一编码器也能按 ADR-0009 的 M4-1
//! 把核心写成五点动态下混，动态核心另可按 ADR-0015 的 M8-3 加写去相关器与 wet 子矩阵。
//! 码表在本地由 `tools/gen_spec_tables.py` 生成。ADR-0003 记录了参考解码器
//! 实测的 3392 个采样延迟、正弦电平和静音结果。公共 API 不作稳定性承诺。
//!
//! - [`bits`]：高位在前、有字节上限的 bit writer，含 `variable_bits()` 和字节对齐。
//! - [`crc`]：`ac4_syncframe` 的 16 位 CRC。
//! - [`frame`]：M1、M2、5.1、M3 和 M4-1 的 `raw_ac4_frame`，包括 TOC、presentation、子流组、音频子流和 presentation 子流。
//! - [`oamd`]：M2 的 OAMD 子流，一帧的更新块及每个对象的增益和位置。
//! - `aspx`：M4-2 动态核心的最小 A-SPX 配置与逐元素数据，开启 `ajoc-tables` 时可用。
//! - [`scene`]：M2 的对象元数据输入，以及从输入时间线到每帧更新块的排布。
//! - [`mdct`]：长帧的正向 MDCT 与 KBD 窗。
//! - [`syncframe`]：带 CRC 的 `ac4_syncframe` 封装。
//! - [`rate`]：ADR-0011 的码率模式，恒定码率的逐帧字节分配与 `ac4_bitrate_dsi` 精度。
//! - [`mp4`]：非分片单轨 MP4 封装，含 M1、M2、5.1、M3 与 M4-1 的 `dac4` 和编辑列表。
//! - [`error`]：结构化错误。
//!
//! 对象聚类属于可选的上游场景处理，不是编码器的前置依赖。

#![forbid(unsafe_code)]

#[cfg(feature = "ajoc-tables")]
mod ajoc;
#[cfg(all(feature = "spec-tables", feature = "ajoc-tables"))]
pub mod ajoc_encoder;
#[cfg(feature = "spec-tables")]
mod asf;
#[cfg(feature = "ajoc-tables")]
pub mod aspx;
#[cfg(all(feature = "spec-tables", feature = "ajoc-tables"))]
mod aspx_estimate;
pub mod bits;
pub mod crc;
#[cfg(all(feature = "spec-tables", feature = "ajoc-tables"))]
mod downmix;
#[cfg(all(feature = "spec-tables", feature = "ajoc-tables"))]
mod dry_matrix;
#[cfg(feature = "spec-tables")]
pub mod encoder;
pub mod error;
#[cfg(feature = "spec-tables")]
pub mod five_one_encoder;
pub mod frame;
#[cfg(feature = "spec-tables")]
mod lfe;
pub mod mdct;
pub mod mp4;
pub mod oamd;
#[cfg(feature = "spec-tables")]
pub mod object_encoder;
pub mod playback;
#[cfg(all(feature = "spec-tables", feature = "ajoc-tables"))]
pub mod program;
#[cfg(all(feature = "spec-tables", feature = "ajoc-tables"))]
mod qmf;
pub mod rate;
#[cfg(feature = "spec-tables")]
mod refinement;
pub mod scene;
pub mod syncframe;
#[cfg(feature = "spec-tables")]
mod tables;
#[cfg(all(feature = "spec-tables", feature = "ajoc-tables"))]
mod wet_matrix;

/// 测试用的确定性粉噪，与例程 `m1_signals` 共用同一实现。
#[cfg(all(test, feature = "spec-tables", feature = "ajoc-tables"))]
#[path = "../examples/support/noise.rs"]
mod test_noise;

#[cfg(feature = "ajoc-tables")]
pub use ajoc::AjocQuantization;
#[cfg(all(feature = "spec-tables", feature = "ajoc-tables"))]
pub use ajoc_encoder::{
    AjocAnalysis, AjocBandSelection, AjocDataPoints, AjocEncoder, AjocOptions, AjocParameterCoding,
    AjocRouting, ConstantRateFrame, CoreAllocation, FrameDependency, IFrameBounds, M3Config,
    M3Encoder, M3GainDeviation, M3Record, QualityEstimate, RoutingReport,
};
#[cfg(feature = "ajoc-tables")]
pub use aspx::{AspxEnvelope, MAX_ASPX_NOISE_INDEX, MAX_ASPX_SIGNAL_INDEX};
pub use bits::BitWriter;
pub use crc::Crc16;
#[cfg(feature = "spec-tables")]
pub use encoder::{M1_DELAY, M1Config, M1Encoder, M1Record};
pub use error::{Error, MetadataIssue, Power, Result};
#[cfg(feature = "spec-tables")]
pub use five_one_encoder::{FiveOneConfig, FiveOneEncoder, FiveOneRecord};
pub use frame::{
    AJOC_CORE_CHANNELS, AJOC_MAX_DECORRELATORS, AJOC_PARAMETER_BANDS, AjocCoreLayout, AjocDownmix,
    AjocDryRow, AjocWetRow, DYNAMIC_CORE_POSITIONS, FIVE_ONE_CHANNELS, FRAME_LENGTH, LFE_MAX_SFB,
    LongFrameSpectrum, MAX_AJOC_OBJECTS, MAX_DYNAMIC_AJOC_OBJECTS, MdCompat, SAMPLE_RATE,
    SequenceCounter, write_five_one_frame, write_object_frame, write_raw_frame,
};
#[cfg(feature = "ajoc-tables")]
pub use frame::{
    AjocBands, AjocDryMatrix, AjocSecondPoint, AjocWetMatrix, DynamicCore, write_ajoc_frame,
    write_aspx_ajoc_frame, write_constant_rate_ajoc_frame, write_dynamic_ajoc_frame,
};
pub use mdct::LongFrameMdct;
pub use mp4::{
    EditWindow, write_ajoc_mp4, write_dynamic_ajoc_mp4, write_five_one_mp4, write_mp4,
    write_object_mp4,
};
pub use oamd::{OamdBlock, OamdFrame, ObjectGain, ObjectPosition, ObjectProperties};
#[cfg(feature = "spec-tables")]
pub use object_encoder::{M2Config, M2Encoder, M2Record};
pub use playback::{AjocPlayback, PlaybackStatus, PlaybackTarget};
pub use rate::{ConstantBitRate, MAX_CONSTANT_BIT_RATE, RateControl};
pub use scene::{
    Event, FRAME_ORIGIN, GainRamps, ObjectMetadata, ObjectSchedule, RoomPosition, Timeline,
};
pub use syncframe::write_sync_frame;
