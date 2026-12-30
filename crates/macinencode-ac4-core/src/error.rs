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
    /// 直接对象码流或轨道的首帧必须能独立建立对象状态。
    FirstFrameNeedsPreroll,
    /// 第 `index` 个对象样本的 TOC 无效，或 A-JOC 子流边界及固定元数据与子集不符。
    InvalidObjectToc { index: usize },
    /// A-JOC 的实际样本 TOC 与轨道 dac4 声明的上混对象数不同。
    AjocTrackObjectCountMismatch {
        index: usize,
        expected: usize,
        found: usize,
    },
    /// A-JOC 的实际样本 TOC 与轨道 dac4 声明的核心写法（`b_static_dmx`）不同。
    AjocTrackDownmixMismatch {
        index: usize,
        expected: crate::frame::AjocDownmix,
        found: crate::frame::AjocDownmix,
    },
    /// 动态核心布局不支持请求的全带列数。
    UnsupportedAjocCoreChannels { channels: usize },
    /// 样本中实际的全带核心列数与轨道声明不符。
    AjocTrackCoreChannelsMismatch {
        index: usize,
        expected: usize,
        found: usize,
    },
    /// 从最近的同步样本开始解码时，第 `index` 个样本需要尚未建立的 A-SPX 配置（从 0 起算）。
    AjocTrackMissingAspxConfig { index: usize },
    /// A-JOC 的实际样本 TOC 的 `b_lfe` 与轨道声明不同（ADR-0010 第 3 条）。
    AjocTrackLfeMismatch {
        index: usize,
        expected: bool,
        found: bool,
    },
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
    /// 对象数不在所用子集的 1 到 `max` 之内：直接对象为 2（ADR-0004 第 1 条），A-JOC 的静态核心为 15（ADR-0008 第 1 条），
    /// 动态核心为 20（ADR-0018 第 1 条）。
    UnsupportedObjectCount { objects: usize, max: usize },
    /// 音频子流数与 OAMD 每块的对象数不同。
    ObjectSubstreamMismatch {
        substreams: usize,
        oamd_objects: usize,
    },
    /// 第 `object` 个对象（从 0 起算）在输入采样 `sample` 的元数据无法按能力描述编码（ADR-0002 第 4 条）。
    /// `sample` 是引起问题的事件起点；初值的问题记为 0。
    Metadata {
        object: usize,
        sample: u64,
        issue: MetadataIssue,
    },
    /// 送入的 PCM 片段数与对象数不同，或各对象的片段长度不同。
    ObjectInputMismatch { objects: usize, slices: usize },
    /// 第 `object` 个对象（从 0 起算）的输入采样 `sample` 不是有限值。
    NonFiniteObjectSample { object: usize, sample: u64 },
    /// 开启 LFE 时，送入了 `slices` 段 PCM：须依次给出 `objects` 个对象的片段和一段 LFE，长度相同（ADR-0010 第 4 条）。
    LfeInputMismatch { objects: usize, slices: usize },
    /// LFE 的输入采样 `sample` 不是有限值。
    NonFiniteLfeSample { sample: u64 },
    /// 5.1 的 LFE 谱用了 `max_sfb` 个比例因子带，超过 `sf_info_lfe` 能表示的 7 个
    /// （`TS103190-1:v1.4.1:4.2.7.2`，ADR-0005 第 4 条）。
    LfeBandsOutOfRange { max_sfb: u8 },
    /// 声道式 5.1 的音频与 presentation 子流合计超过 ADR-0005 的互操作上限。
    FiveOnePayloadTooLarge { bytes: usize, limit_bytes: usize },
    /// 直接对象或 A-JOC 一帧的全部子流合计 `bytes` 字节，超过 ADR-0004、ADR-0008 的互操作上限 `limit_bytes`。
    SubstreamPayloadTooLarge { bytes: usize, limit_bytes: usize },
    /// A-JOC 的静态下混按 `R + 1` 步渲染增益渐变（ADR-0008 第 5 条），不接受 `ramps r` 的步数约定。
    GainRampsUnsupported,
    /// A-JOC 一帧给出 `parameter_rows` 个对象的 dry 参数，OAMD 每块有 `oamd_objects` 个对象。
    AjocObjectMismatch {
        parameter_rows: usize,
        oamd_objects: usize,
    },
    /// 一组 A-JOC 参数有 `bands` 个参数带，不是 `ajoc_num_bands` 的取值之一（`TS103190-2:v1.3.1:6.3.6.2.3` 表 78）。
    UnsupportedAjocBandCount { bands: usize },
    /// 待编码的 A-JOC 量化索引或时间差分的参考在第 `band` 带取 `index`，不小于该矩阵与量化方式的等级数 `levels`
    /// （`TS103190-2:v1.3.1:5.7.3.2` 伪代码 16）。
    AjocIndexOutOfRange { band: usize, index: u8, levels: u8 },
    /// A-SPX 只用于 ADR-0009 的动态核心，编码设置却选了静态核心。
    AspxNeedsDynamicCore,
    /// 独立 LFE 只用于 ADR-0010 的动态核心，编码设置或轨道声明却选了静态核心。
    LfeNeedsDynamicCore,
    /// A-SPX 量化索引超出本子集所用 F0 码本的范围；`field` 是字段名。
    AspxIndexOutOfRange {
        field: &'static str,
        index: u8,
        max: u8,
    },
    /// 时间差分的参考有 `reference_bands` 个参数带，待编码的参数有 `bands` 个。
    AjocReferenceMismatch {
        bands: usize,
        reference_bands: usize,
    },
    /// 第 `point` 个数据点上第 `object` 个对象第 `channel` 路 dry 行的第 `band` 项在所写的参数带之外，却不是细量化
    /// 零点 50（ADR-0012 第 2 条）。数据点从 0 起算。
    AjocUnusedBandNotZero {
        point: usize,
        object: usize,
        channel: usize,
        band: usize,
    },
    /// 给出 `flags` 个对象缺席标志，dry 参数有 `objects` 个对象。
    AjocAbsentFlagsMismatch { objects: usize, flags: usize },
    /// 第 `object` 个对象标为缺席，第 `point` 个数据点在所写参数带内的 dry 索引却不全为 50，或 wet 索引不全为 20
    /// （ADR-0012 第 3 条，ADR-0015 第 2 条）。
    AjocAbsentObjectNotSilent { point: usize, object: usize },
    /// 依赖帧给出 `references` 个对象的 dry 或 wet 时间差分前值，dry 参数有 `objects` 个对象（ADR-0012 第 4 条，
    /// ADR-0015 第 3 条）。
    AjocTimeReferenceMismatch { objects: usize, references: usize },
    /// 粗量化的第 `point` 个数据点上，第 `object` 个对象第 `channel` 路 dry 行在所写的第 `band` 个参数带上是奇数
    /// 细量化索引 `index`，表 29 没有这一级（ADR-0013 第 2 条）。
    AjocIndexNotCoarse {
        point: usize,
        object: usize,
        channel: usize,
        band: usize,
        index: u8,
    },
    /// 第二个数据点给出 `rows` 个对象的 dry 行，第一个数据点有 `objects` 个（ADR-0014 第 2 条）。
    AjocSecondPointMismatch { objects: usize, rows: usize },
    /// 第二个数据点的 `ajoc_start_pos` 为 `second`，须大于第一个数据点的 `first` 且不超过 31（ADR-0014 第 2 条）。
    AjocDataPointStartOutOfRange { first: u8, second: u8 },
    /// `decorrelators` 个去相关器不在 1 到 `max` 之间（`ajoc_num_decorr` 为 3 位，`TS103190-2:v1.3.1:6.2.5.1`；
    /// 编码器的上限见 ADR-0015 第 4 条）。
    UnsupportedDecorrelatorCount { decorrelators: u8, max: usize },
    /// 第 `point` 个数据点给出 `rows` 个对象的 wet 行，dry 参数有 `objects` 个对象（ADR-0015 第 2 条）。
    AjocWetRowsMismatch {
        point: usize,
        objects: usize,
        rows: usize,
    },
    /// wet 子矩阵有 `wet_points` 个数据点，dry 有 `dry_points` 个；两者同写一组 `ajoc_data_point_info`
    /// （`TS103190-2:v1.3.1:6.2.5.3`，ADR-0015 第 2 条）。
    AjocWetPointMismatch {
        dry_points: usize,
        wet_points: usize,
    },
    /// 第 `point` 个数据点上第 `object` 个对象第 `decorrelator` 行 wet 参数的第 `band` 项不在所写的去相关器或参数带
    /// 之内，却不是细量化零点 20（ADR-0015 第 2 条）。
    AjocUnusedWetNotZero {
        point: usize,
        object: usize,
        decorrelator: usize,
        band: usize,
    },
    /// 粗量化的第 `point` 个数据点上，第 `object` 个对象第 `decorrelator` 行 wet 参数在所写的第 `band` 个参数带上是
    /// 奇数细量化索引 `index`，表 31 没有这一级（ADR-0015 第 2 条）。
    AjocWetIndexNotCoarse {
        point: usize,
        object: usize,
        decorrelator: usize,
        band: usize,
        index: u8,
    },
    /// 带数约简与去相关器同用（ADR-0016 第 1 条）。伪代码 18 按参数带序号跨对象累加去相关器的输入矩阵，各对象带数
    /// 不同时没有定义。
    AjocBandReductionWithDecorrelators,
    /// dry 估计的时间平滑强度 `smoothing` 大于编码器的上限 `max`（ADR-0017 第 5 条）。
    UnsupportedDrySmoothing { smoothing: u8, max: u8 },
    /// ADR-0012 的参数带数、稀疏矩阵和对象缺席，ADR-0013 的粗量化、ADR-0014 的第二个数据点、ADR-0015 的去相关器、
    /// ADR-0016 的带数约简和 ADR-0017 的时间平滑只用于动态核心，编码设置却选了静态核心。
    ParameterCodingNeedsDynamicCore,
    /// 自动选带只用于恒定码率（ADR-0012 第 2 条），编码设置却选了固定量化。
    AutomaticBandsNeedConstantRate,
    /// 统一偏移以外的核心分配只用于恒定码率（ADR-0019 第 4 条），编码设置却选了固定量化。
    CoreAllocationNeedsConstantRate,
    /// ADR-0012 的入口间隔、时间差分和 OAMD 复用只用于动态核心，编码设置却选了静态核心。
    FrameDependencyNeedsDynamicCore,
    /// 5.1 的六路 PCM 片段长度不同：第 `channel` 路（从 0 起算，依次为 L、R、C、LFE、Ls、Rs）有 `samples` 个采样，
    /// 第 0 路有 `expected` 个。
    ChannelInputMismatch {
        channel: usize,
        samples: usize,
        expected: usize,
    },
    /// 5.1 第 `channel` 路（从 0 起算）的输入采样 `sample` 不是有限值。
    NonFiniteChannelSample { channel: usize, sample: u64 },
    /// 第 `frame` 帧的分析窗内，LFE 输入在可传输的前 7 个比例因子带以外的功率超限（ADR-0005 第 4 条）。
    /// `power` 是全带功率，`out_of_band` 是带外功率，都按满幅为 1 的 PCM 计。
    LfeOutOfBand {
        frame: u64,
        power: Power,
        out_of_band: Power,
    },
    /// 恒定码率不在 1–1 500 000 bit/s 内（ADR-0011 第 2 条）。
    ConstantBitRateOutOfRange { bit_rate: u32 },
    /// 恒定码率的帧序号 `frame` 加 1 溢出，无法计算累计字节数。
    ConstantRateFrameIndexOverflow { frame: u64 },
    /// 未填充的 `raw_ac4_frame` 有 `bytes` 字节，超过恒定码率给该帧的 `frame_bytes` 字节。
    ConstantRateFrameTooLarge { bytes: usize, frame_bytes: usize },
    /// 第 `frame` 帧的所有可表示候选都超过 `budget_bytes`；`required_bytes` 是其中最短的未填充帧长（ADR-0011 第 2 条）。
    ConstantRateBudgetExceeded {
        frame: u64,
        budget_bytes: usize,
        required_bytes: usize,
    },
    /// 恒定码率只用于 ADR-0011 的动态核心，编码设置却选了静态核心。
    ConstantRateNeedsDynamicCore,
    /// 恒定码率的最大计划帧长 `frame_bytes` 超过编码设置的 `limit_bytes`。
    ConstantRateExceedsFrameLimit {
        frame_bytes: usize,
        limit_bytes: usize,
    },
    /// 第 `index` 个 A-JOC 样本的 TOC 码率信令与轨道声明不符。`expected` 和 `found` 表示是否为恒定码率。
    AjocTrackRateMismatch {
        index: usize,
        expected: bool,
        found: bool,
    },
    /// 第 `index` 个恒定码率样本有 `found` 字节，按声明的码率应为 `expected` 字节。
    AjocTrackFrameSizeMismatch {
        index: usize,
        expected: usize,
        found: usize,
    },
    /// 第 `index` 个 A-JOC 样本的 TOC 写 `md_compat = found`，轨道 dac4 按首样本写 `expected`（ADR-0018 第 3 条）。
    AjocTrackMdCompatMismatch {
        index: usize,
        expected: u8,
        found: u8,
    },
    /// `md_compat` 不能标示上混 `objects` 个全带对象的当前核心 presentation：须为 1、2、3 或 7 且不低于表 55 的最低等级
    /// `minimum`，或为 Dolby 码流实测的 4；静态核心只写最低等级（`TS103190-2:v1.3.1:6.3.2.2.3`，ADR-0018 第 3 条）。
    UnsupportedMdCompat {
        md_compat: u8,
        objects: usize,
        minimum: u8,
    },
    /// 指定 `md_compat` 只用于动态核心，编码设置却选了静态核心（ADR-0018 第 3 条）。
    MdCompatNeedsDynamicCore,
    /// 自适应对象分配只能用于动态核心。
    AdaptiveRoutingNeedsDynamicCore,
    /// 写核心前的分配使对象声像超出该布局的冻结限值，见 ADR-0021。
    RoutingLimitExceeded { object: usize, metric: &'static str },
    /// DRP 4.3 显式对象模式截短了同长度对照的 MP4 输出，见 ADR-0024。
    DrpObjectDuration {
        input_samples: u64,
        rendered_samples: u64,
    },
    /// DRP 4.3 显式对象模式需要第二个入口和足够的后续节目长度。
    DrpObjectStartup {
        input_samples: u64,
        second_entry: Option<u64>,
        remaining: u64,
        required: u64,
    },
    /// 调用方指定了播放目标，当前组合未验证、静音、丢失标记或解码失败。
    PlaybackUnavailable {
        target: crate::PlaybackTarget,
        profile: crate::AjocPlayback,
        status: crate::PlaybackStatus,
    },
}

/// 预检报告的功率值。按位保存和比较，使 [`Error`] 保持 `Eq`。
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Power(u64);

impl Power {
    /// 保存一个功率值。
    #[must_use]
    pub const fn new(value: f64) -> Self {
        Self(value.to_bits())
    }

    /// 功率值。
    #[must_use]
    pub const fn value(self) -> f64 {
        f64::from_bits(self.0)
    }
}

impl fmt::Debug for Power {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:e}", self.value())
    }
}

/// 元数据无法编码的原因（ADR-0004 第 5、6 条）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum MetadataIssue {
    /// 坐标不在 AC-4 标准精度网格上，或超出 `[−1, 1]`。
    PositionOffGrid,
    /// 增益不是 −49 到 +15 的整数 dB，也不是静音。
    GainOffGrid,
    /// 位置过渡的时长大于 0。渲染器在端点的扬声器增益之间插值，不保留几何轨迹。
    PositionTransition,
    /// 增益过渡的时长大于 0，而编码设置只接受跳变。
    GainTransition,
    /// 事件没有按采样非降序排列。
    EventsOutOfOrder,
    /// 更新块的生效采样与同一帧的其他块不在同一个 32 采样网格上。
    UpdateOffGrid,
    /// 一帧需要的更新块超过 7 个。
    TooManyBlocks,
    /// 过渡的步数超出单块可编码的范围，或事件终点超出采样上限。
    RampTooLong,
    /// 找不到能保持输入轨迹的块安排，例如共用块的中间值无法精确编码。
    TrajectoryNotRepresentable,
    /// 事件起点不在输入采样范围内。
    EventAfterInput,
}

impl fmt::Display for MetadataIssue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::PositionOffGrid => "the position is not on the AC-4 standard-precision grid",
            Self::GainOffGrid => "the gain is not a whole dB from -49 to +15 or silence",
            Self::PositionTransition => {
                "position transitions longer than 0 samples are not supported"
            }
            Self::GainTransition => "gain ramps are not enabled",
            Self::EventsOutOfOrder => "events are not in sample order",
            Self::UpdateOffGrid => "the update does not share the 32-sample grid of its frame",
            Self::TooManyBlocks => "the frame needs more than 7 update blocks",
            Self::RampTooLong => "the transition is too long for one block",
            Self::TrajectoryNotRepresentable => "no block arrangement keeps the input trajectory",
            Self::EventAfterInput => "the event starts after the end of the input",
        })
    }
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
            Self::FirstFrameNeedsPreroll => {
                f.write_str("the first object frame requires preceding metadata")
            }
            Self::InvalidObjectToc { index } => {
                write!(
                    f,
                    "sample {index} has an invalid object TOC or A-JOC substream"
                )
            }
            Self::SyncFrameTooLarge { bytes } => write!(
                f,
                "a raw frame of {bytes} bytes exceeds the 24-bit sync frame size"
            ),
            Self::EmptyTrack => write!(f, "an MP4 track needs at least one frame"),
            Self::AjocTrackLfeMismatch {
                index,
                expected,
                found,
            } => write!(
                f,
                "A-JOC sample {index} has b_lfe = {}, but the track declares {}",
                u8::from(found),
                u8::from(expected)
            ),
            Self::UnsupportedAjocCoreChannels { channels } => write!(
                f, "unsupported A-JOC core size {channels} (expected 5, 7, 9 or 11 full-band signals)"
            ),
            Self::AjocTrackCoreChannelsMismatch { index, expected, found } => write!(
                f, "A-JOC sample {index} has {found} full-band core signals, expected {expected}"
            ),
            Self::AjocTrackMissingAspxConfig { index } => write!(
                f,
                "A-JOC sample {index} requires an A-SPX configuration from its preceding sync sample"
            ),
            Self::AjocTrackObjectCountMismatch {
                index,
                expected,
                found,
            } => {
                write!(
                    f,
                    "A-JOC sample {index} has {found} upmix objects; the track declares {expected}"
                )
            }
            Self::AjocTrackDownmixMismatch {
                index,
                expected,
                found,
            } => {
                let name = |downmix| match downmix {
                    crate::frame::AjocDownmix::Static => "a static",
                    crate::frame::AjocDownmix::Dynamic => "a dynamic",
                };
                write!(
                    f,
                    "A-JOC sample {index} has {} core; the track declares {} core",
                    name(found),
                    name(expected)
                )
            }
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
            Self::UnsupportedObjectCount { objects, max } => {
                write!(f, "{objects} objects are outside the supported 1 to {max}")
            }
            Self::ObjectSubstreamMismatch {
                substreams,
                oamd_objects,
            } => write!(
                f,
                "{substreams} object substreams do not match {oamd_objects} objects in the OAMD"
            ),
            Self::Metadata {
                object,
                sample,
                issue,
            } => write!(f, "object {object} at sample {sample}: {issue}"),
            Self::ObjectInputMismatch { objects, slices } => write!(
                f,
                "{slices} PCM slices of equal length are needed, one for each of {objects} objects"
            ),
            Self::LfeInputMismatch { objects, slices } => write!(
                f,
                "{slices} PCM slices were given; {objects} object slices followed by one LFE slice of equal length are needed"
            ),
            Self::NonFiniteLfeSample { sample } => {
                write!(f, "LFE sample {sample} is not finite")
            }
            Self::NonFiniteObjectSample { object, sample } => {
                write!(f, "sample {sample} of object {object} is not finite")
            }
            Self::LfeBandsOutOfRange { max_sfb } => write!(
                f,
                "the LFE spectrum uses {max_sfb} scale factor bands, more than the 7 of sf_info_lfe"
            ),
            Self::FiveOnePayloadTooLarge { bytes, limit_bytes } => write!(
                f,
                "5.1 substreams total {bytes} bytes, exceeding the compatibility limit of {limit_bytes} bytes"
            ),
            Self::SubstreamPayloadTooLarge { bytes, limit_bytes } => write!(
                f,
                "substreams total {bytes} bytes, exceeding the compatibility limit of {limit_bytes} bytes"
            ),
            Self::GainRampsUnsupported => write!(
                f,
                "the A-JOC static downmix renders gain ramps in R + 1 steps; use `ramps r+1` or `ramps reject`"
            ),
            Self::AjocObjectMismatch {
                parameter_rows,
                oamd_objects,
            } => write!(
                f,
                "A-JOC parameters for {parameter_rows} objects do not match {oamd_objects} objects in the OAMD"
            ),
            Self::UnsupportedAjocBandCount { bands } => write!(
                f,
                "unsupported A-JOC band count {bands} (TS103190-2:v1.3.1:6.3.6.2.3, table 78)"
            ),
            Self::AjocIndexOutOfRange {
                band,
                index,
                levels,
            } => write!(
                f,
                "A-JOC index {index} in band {band} is not below the {levels} quantization levels"
            ),
            Self::AspxNeedsDynamicCore => {
                f.write_str("A-SPX is only supported with the dynamic five-point core")
            }
            Self::LfeNeedsDynamicCore => {
                f.write_str("an independent LFE is only supported with the dynamic five-point core")
            }
            Self::AspxIndexOutOfRange { field, index, max } => {
                write!(f, "A-SPX {field} index {index} exceeds {max}")
            }
            Self::AjocReferenceMismatch {
                bands,
                reference_bands,
            } => write!(
                f,
                "the time-differential reference has {reference_bands} bands, the A-JOC parameters have {bands}"
            ),
            Self::AjocUnusedBandNotZero {
                point,
                object,
                channel,
                band,
            } => write!(
                f,
                "A-JOC data point {point}, object {object}, core channel {channel} has a non-zero dry index \
                 in band {band}, beyond the parameter bands being written"
            ),
            Self::AjocAbsentFlagsMismatch { objects, flags } => write!(
                f,
                "{flags} A-JOC absence flags do not match the {objects} objects"
            ),
            Self::AjocAbsentObjectNotSilent { point, object } => write!(
                f,
                "A-JOC object {object} is marked absent but has non-zero dry or wet parameters at data point \
                 {point}"
            ),
            Self::AjocTimeReferenceMismatch {
                objects,
                references,
            } => write!(
                f,
                "{references} time-differential references were given for {objects} A-JOC objects"
            ),
            Self::AjocIndexNotCoarse {
                point,
                object,
                channel,
                band,
                index,
            } => write!(
                f,
                "A-JOC data point {point}, object {object}, core channel {channel} has the odd fine dry index \
                 {index} in band {band}, which coarse quantization cannot represent"
            ),
            Self::AjocSecondPointMismatch { objects, rows } => write!(
                f,
                "the second A-JOC data point has dry rows for {rows} objects, the first has {objects}"
            ),
            Self::AjocDataPointStartOutOfRange { first, second } => write!(
                f,
                "the second A-JOC data point starts at time slot {second}, which must be after slot {first} \
                 and at most 31"
            ),
            Self::UnsupportedDecorrelatorCount { decorrelators, max } => write!(
                f,
                "{decorrelators} A-JOC decorrelators are not between 1 and {max}"
            ),
            Self::AjocWetRowsMismatch {
                point,
                objects,
                rows,
            } => write!(
                f,
                "A-JOC data point {point} has wet rows for {rows} objects, the dry parameters have {objects}"
            ),
            Self::AjocWetPointMismatch {
                dry_points,
                wet_points,
            } => write!(
                f,
                "the A-JOC wet matrix has {wet_points} data points, the dry matrix has {dry_points}"
            ),
            Self::AjocUnusedWetNotZero {
                point,
                object,
                decorrelator,
                band,
            } => write!(
                f,
                "A-JOC data point {point}, object {object}, decorrelator {decorrelator} has a non-zero wet \
                 index in band {band}, beyond the decorrelators and parameter bands being written"
            ),
            Self::AjocWetIndexNotCoarse {
                point,
                object,
                decorrelator,
                band,
                index,
            } => write!(
                f,
                "A-JOC data point {point}, object {object}, decorrelator {decorrelator} has the odd fine wet \
                 index {index} in band {band}, which coarse quantization cannot represent"
            ),
            Self::AjocBandReductionWithDecorrelators => f.write_str(
                "A-JOC parameter band reduction cannot be combined with decorrelators",
            ),
            Self::UnsupportedDrySmoothing { smoothing, max } => write!(
                f,
                "A-JOC dry smoothing strength {smoothing} exceeds the encoder limit {max}"
            ),
            Self::ParameterCodingNeedsDynamicCore => f.write_str(
                "A-JOC parameter band counts, sparse matrices, absent objects, coarse quantization, a \
                 second data point, decorrelators, band reduction and dry smoothing are only supported \
                 with the dynamic five-point core",
            ),
            Self::AutomaticBandsNeedConstantRate => f.write_str(
                "automatic A-JOC parameter band selection is only supported with a constant bit rate",
            ),
            Self::CoreAllocationNeedsConstantRate => f.write_str(
                "refining core channels with the frame fill is only supported with a constant bit rate",
            ),
            Self::FrameDependencyNeedsDynamicCore => f.write_str(
                "I-frame intervals, time-differential A-JOC parameters and OAMD reuse are only \
                 supported with the dynamic five-point core",
            ),
            Self::ChannelInputMismatch {
                channel,
                samples,
                expected,
            } => write!(
                f,
                "5.1 channel {channel} has {samples} samples, but channel 0 has {expected}"
            ),
            Self::NonFiniteChannelSample { channel, sample } => {
                write!(f, "sample {sample} of 5.1 channel {channel} is not finite")
            }
            Self::LfeOutOfBand {
                frame,
                power,
                out_of_band,
            } => write!(
                f,
                "the LFE input of frame {frame} has {:e} of its {:e} power above the 7 transmittable scale factor bands; \
                 low-pass it before encoding",
                out_of_band.value(),
                power.value()
            ),
            Self::ConstantBitRateOutOfRange { bit_rate } => write!(
                f,
                "a constant bit rate of {bit_rate} bit/s is outside 1 to 1500000 bit/s"
            ),
            Self::ConstantRateFrameIndexOverflow { frame } => {
                write!(f, "constant-rate frame {frame} has no successor index")
            }
            Self::ConstantRateFrameTooLarge { bytes, frame_bytes } => write!(
                f,
                "the frame needs {bytes} bytes before padding, more than its {frame_bytes}-byte constant-rate size"
            ),
            Self::ConstantRateBudgetExceeded {
                frame,
                budget_bytes,
                required_bytes,
            } => write!(
                f,
                "frame {frame} needs at least {required_bytes} bytes at every scale factor offset, \
                 more than its {budget_bytes}-byte constant-rate budget"
            ),
            Self::ConstantRateNeedsDynamicCore => f.write_str(
                "a constant bit rate is only supported with the dynamic five-point core",
            ),
            Self::ConstantRateExceedsFrameLimit {
                frame_bytes,
                limit_bytes,
            } => write!(
                f,
                "constant-rate frames of up to {frame_bytes} bytes exceed the {limit_bytes}-byte frame limit"
            ),
            Self::AjocTrackRateMismatch {
                index,
                expected,
                found,
            } => write!(
                f,
                "A-JOC sample {index} {} constant-rate signalling, but the track {}",
                if found { "has" } else { "lacks" },
                if expected {
                    "declares a constant bit rate"
                } else {
                    "does not"
                }
            ),
            Self::AjocTrackFrameSizeMismatch {
                index,
                expected,
                found,
            } => write!(
                f,
                "constant-rate A-JOC sample {index} has {found} bytes instead of {expected}"
            ),
            Self::AjocTrackMdCompatMismatch {
                index,
                expected,
                found,
            } => write!(
                f,
                "A-JOC sample {index} signals md_compat {found}, but the first sample and the track signal {expected}"
            ),
            Self::UnsupportedMdCompat {
                md_compat,
                objects,
                minimum,
            } => write!(
                f,
                "md_compat {md_compat} cannot signal an upmix object count of {objects}: use 1, 2, 3 or 7 \
                 no lower than {minimum}, or the observed 4 with the dynamic core"
            ),
            Self::DrpObjectDuration { input_samples, rendered_samples } => write!(
                f,
                "DRP 4.3.0.19350 objects (5.1) truncates the MP4 duration to {rendered_samples} of {input_samples} samples"
            ),
            Self::DrpObjectStartup { second_entry: None, .. } => f.write_str(
                "DRP 4.3.0.19350 objects (5.1) needs a second independent frame for startup"
            ),
            Self::DrpObjectStartup { second_entry: Some(frame), remaining, required, .. } => write!(
                f,
                "DRP 4.3.0.19350 objects (5.1) has only {remaining} programme samples from the second independent frame {frame}, verified startup requires at least {required}"
            ),
            Self::PlaybackUnavailable {
                target,
                profile,
                status,
            } => write!(
                f,
                "{target}: {status} for {:?} {}-channel {} core{}, {} objects, md_compat {}",
                profile.downmix,
                profile.layout.channels(),
                if profile.aspx { "A-SPX" } else { "SIMPLE" },
                if profile.lfe { " with LFE" } else { "" },
                profile.objects,
                profile.md_compat,
            ),
            Self::RoutingLimitExceeded { object, metric } => write!(
                f,
                "object {object} exceeds the adaptive routing {metric} limit"
            ),
            Self::AdaptiveRoutingNeedsDynamicCore => f.write_str("adaptive routing requires a dynamic A-JOC core"),
            Self::MdCompatNeedsDynamicCore => f.write_str(
                "an explicit md_compat is only supported with the dynamic five-point core",
            ),
        }
    }
}

impl core::error::Error for Error {}
