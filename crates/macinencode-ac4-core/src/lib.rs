//! 实验性 AC-4 编码核心，把 48 kHz PCM 和对象元数据编成 `raw_ac4_frame`，再封装为同步帧或 MP4。
//!
//! 只实现 AC-4 的受限子集，公共 API 不作稳定性承诺。对象聚类属于可选的上游场景处理，不是编码器的前置依赖。
//!
//! # 编码器
//!
//! | 模块 | 输入 | 依据 |
//! | --- | --- | --- |
//! | `ajoc_encoder` | 1–20 个对象，5、7、9、11 路动态核心，可选独立 LFE、A-SPX 和恒定码率 | ADR-0009 至 ADR-0022、ADR-0024 |
//! | `ajoc_encoder` | 1–15 个对象，静态 5.0 核心 | ADR-0008 |
//! | `program` | 同上动态核心，为整片选择核心路数和参数 | ADR-0023 |
//! | `object_encoder` | 1 或 2 个直接编码对象 | ADR-0004 |
//! | `five_one_encoder` | 声道式 5.1 | ADR-0005 |
//! | `encoder` | 单声道 | ADR-0003 |
//!
//! 编码器按流式接口工作：`push` 送入任意长度的 PCM 片段并返回已完成的帧，`finish` 排空并返回编码记录。
//! 输出与片段的切分方式无关。
//!
//! # Feature
//!
//! 两项 feature 编入由 `tools/gen_spec_tables.py` 在本地生成的规范码表，缺省都关闭。编译时用环境变量
//! `MACINENCODE_SPEC_TABLES` 指定码表目录。
//!
//! - `spec-tables`：ASF 谱编码，开启 `encoder`、`object_encoder` 和 `five_one_encoder`。
//! - `ajoc-tables`：A-JOC 参数与 A-SPX 的码本，开启 `aspx` 和 A-JOC 写帧函数。
//! - 两项同时开启时，另有 `ajoc_encoder` 和 `program`。
//!
//! # 基础模块
//!
//! 以下模块不需要码表：
//!
//! - [`bits`]：高位在前、有字节上限的 bit writer，含 `variable_bits()` 和字节对齐。
//! - [`crc`]：`ac4_syncframe` 的 16 位 CRC。
//! - [`frame`]：各子集的 `raw_ac4_frame`，包括 TOC、presentation、子流组和子流，以及核心布局与 `md_compat`。
//! - [`oamd`]：OAMD 子流，一帧的更新块及每个对象的增益和位置。
//! - [`scene`]：对象元数据输入，以及从输入时间线到每帧更新块的排布。
//! - [`mdct`]：长帧的正向 MDCT 与 KBD 窗。
//! - [`rate`]：固定量化与恒定码率，恒定码率的逐帧字节分配与 `ac4_bitrate_dsi` 精度（ADR-0011）。
//! - [`syncframe`]：带 CRC 的 `ac4_syncframe` 封装。
//! - [`mp4`]：非分片单轨 MP4 封装，含 `dac4`、编辑列表和同步样本表。
//! - [`playback`]：已实测播放目标的静态查询（ADR-0024）。
//! - [`error`]：结构化错误。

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

/// 测试用的确定性粉噪，与例程 `mono_signals` 共用同一实现。
#[cfg(all(test, feature = "spec-tables", feature = "ajoc-tables"))]
#[path = "../examples/support/noise.rs"]
mod test_noise;

#[cfg(feature = "ajoc-tables")]
pub use ajoc::AjocQuantization;
#[cfg(all(feature = "spec-tables", feature = "ajoc-tables"))]
pub use ajoc_encoder::{
    AjocAnalysis, AjocBandSelection, AjocConfig, AjocDataPoints, AjocEncoder, AjocGainDeviation,
    AjocOptions, AjocParameterCoding, AjocRecord, AjocRouting, ConstantRateFrame, CoreAllocation,
    FiveChannelAjocEncoder, FrameDependency, IFrameBounds, QualityEstimate, RoutingReport,
};
#[cfg(feature = "ajoc-tables")]
pub use aspx::{AspxEnvelope, MAX_ASPX_NOISE_INDEX, MAX_ASPX_SIGNAL_INDEX};
pub use bits::BitWriter;
pub use crc::Crc16;
#[cfg(feature = "spec-tables")]
pub use encoder::{MONO_DELAY, MonoConfig, MonoEncoder, MonoRecord};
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
pub use object_encoder::{DirectObjectConfig, DirectObjectEncoder, DirectObjectRecord};
pub use playback::{AjocPlayback, PlaybackStatus, PlaybackTarget};
pub use rate::{ConstantBitRate, MAX_CONSTANT_BIT_RATE, RateControl};
pub use scene::{
    Event, FRAME_ORIGIN, GainRamps, ObjectMetadata, ObjectSchedule, RoomPosition, Timeline,
};
pub use syncframe::write_sync_frame;
