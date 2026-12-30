//! 受限 A-JOC 编码器：把 48 kHz 单声道 PCM 和对象元数据编成 ADR-0008 的受限 A-JOC `raw_ac4_frame`。静态核心至多 15 个对象，
//! 动态核心至多 20 个（ADR-0018 第 1 条）。
//!
//! 第 i 帧依次：
//!
//! - 按输入轨迹把各对象渲染到所选下混布局（ADR-0008、ADR-0020），只用 TS 103 448 的点声源声像；
//! - 各路下混沿用单声道路径：长块覆盖输入 `[(i − 1) × 2048, (i + 1) × 2048)`，按块自适应比例因子量化，
//!   上限为配置的比例因子；
//! - 下混与增益前的对象本体在输入 `[i × 2048 − 736, (i + 1) × 2048 − 736)` 上连续做 QMF 分析，估计 dry 矩阵
//!   （ADR-0008 第 6 条）；
//! - 写入 [`ObjectSchedule::frame`] 给出的 OAMD。
//!
//! [`AjocConfig::downmix`] 取 [`AjocDownmix::Dynamic`] 时，按 ADR-0020 写入 5、7、9 或 11 路动态核心。
//! 再开启 [`AjocConfig::aspx`] 时按 A-SPX 改用 A-SPX：核心只编码交叉子带
//! 以下的谱线，各路按同一参数窗估计 A-SPX 频段的包络和噪声底。
//!
//! [`AjocConfig::lfe`] 在动态核心上加入 ADR-0010 的一路独立 LFE。LFE 不进下混、dry 估计和 A-SPX，沿用声道式 5.1 的
//! 分帧、带外功率预检和 28 线截断（ADR-0005 第 4 条），在两份 OAMD 中都是对象 0。
//!
//! [`AjocConfig::rate`] 取 [`RateControl::Constant`] 时按 ADR-0011 写恒定码率：每帧先按原规则选出各路的比例因子，
//! 再统一加偏移 `Δ`（8 位饱和），从 0 起逐一试写，取未填充帧长不超过该帧预算的最小 `Δ`。每个候选都按其量化误差
//! 重算 dry，QMF 分析、OAMD、A-SPX 包络与 LFE 每帧只算一次。选定的帧在最后一个子流之后补零到预算。
//! [`AjocConfig::allocation`] 取 [`CoreAllocation::RefineWithFill`] 时按 ADR-0019 再用填充逐路细化：偏移大于 0 且有填充
//! 的帧，按细化一步减少的谱域误差占本路能量的比例逐路改用小一级的偏移，重算 dry 后整帧放得下才接受，每路至多一步。
//!
//! [`AjocConfig::parameters`] 选择 ADR-0012 的 dry 参数写法，只用于动态核心：参数带数决定 dry 估计与核心误差
//! 按表 28 的哪一列累加；稀疏矩阵省略能少写 5 位以上的零行；对象在本帧和上一正式帧的 dry 行都为零时写作缺席。
//! 缺省写法即 ADR-0008 的 23 带稠密矩阵，输出不变。恒定码率的每个候选都按上一正式帧判断缺席，选定候选后才更新。
//! 恒定码率下可请求自动选带（ADR-0012 第 2 条）：码率、核心配置、比例因子上限和参数写法与某个已验收档位逐项相同时
//! 取该档位的带数，其余取 23 带。选定的带数在构造时确定，整条流不变。
//! 同一选项还可选 ADR-0013 的粗量化，以及 ADR-0014 的每帧两个数据点：参数窗按时隙 16 分成两半，各自估计并从
//! 各自的起始时隙一步切换。ADR-0015 的去相关器按 dry 未能恢复的对象二阶矩估计 wet 子矩阵，只有共用核心声道的对象
//! 参与；wet 与 dry 共用带数、量化方式、数据点、稀疏掩码、缺席标志和时间差分。
//!
//! [`AjocConfig::dependency`] 选择 ADR-0012 的跨帧写法，同样只用于动态核心：按 I 帧候选间隔安排随机访问入口，
//! 依赖帧的 dry 行可对上一帧做时间差分，两份 OAMD 可复用上一有效块的属性或省去全部块。编码器保存解码端在上一正式帧
//! 之后的前值；恒定码率的每个候选都从这份状态开始，选定候选后才更新。缺省写法每帧请求入口，输出不变。
//!
//! 元数据在构造时一次校验并排块。帧数和核心延迟与单声道相同：输入结束时补零并排空重叠，写足覆盖解码输出
//! `[D, D + N)` 的帧。静态下混按 `R + 1` 步渲染增益渐变，所以只接受 [`GainRamps::Reject`] 和
//! [`GainRamps::RPlusOneSteps`]。

mod routing;
mod score;
use routing::Router;
pub use routing::{AjocRouting, RoutingReport};
pub use score::QualityEstimate;
use score::{Scorer, TrialFrame};

use core::num::NonZeroU32;

use crate::ajoc::{AjocQuantization, FINE_DRY_ZERO, FINE_WET_ZERO, fine_dry_value};
use crate::asf::{block_scale_factor, encode, quantize_lines, reconstruct_lines};
use crate::aspx_estimate::{AspxEnvelopeEstimator, CROSSOVER_LINE};
use crate::bits::BitWriter;
use crate::downmix::StaticDownmix;
use crate::dry_matrix::{
    DryMatrixEstimator, FrameMoments, MomentSmoother, ObjectRoute, PARAMETER_WINDOW,
    metadata_steady, relative_core_noise, routed_objects,
};
use crate::encoder::{MONO_DELAY, MONO_FIRST_WINDOW_START};
use crate::error::{Error, Result};
use crate::frame::{
    AJOC_CORE_CHANNELS, AjocBands, AjocCoreLayout, AjocDownmix, AjocDryMatrix, AjocDryRow,
    AjocPrevious, AjocSecondPoint, AjocWetMatrix, AjocWetRow, DynamicCore, FrameLinks,
    LongFrameSpectrum, MAX_AJOC_OBJECTS, MdCompat, SequenceCounter, dynamic_core_oamd,
    pad_constant_rate_frame, regroup_bands, write_ajoc_frame, write_linked_dynamic_ajoc_frame,
    write_unpadded_constant_rate_frame, writes_iframe,
};
use crate::lfe::{LfeBandCheck, lfe_spectrum};
use crate::mdct::{LONG_BLOCK_LINES, LONG_BLOCK_WINDOW, LongFrameMdct};
use crate::oamd::{OamdCoding, OamdFrame, OamdHistory};
use crate::qmf::HISTORY;
use crate::rate::{ConstantBitRate, RateControl};
use crate::scene::{FRAME_ORIGIN, GainRamps, ObjectMetadata, ObjectSchedule};
use crate::wet_matrix::{ENCODER_DECORRELATORS, WetModel};

/// 第 i 帧参数窗的起点相对 `i × 2048` 的偏移：352 个采样的帧对齐加 6 个 QMF 历史时隙（ADR-0008 第 6 条）。
pub const PARAMETER_WINDOW_OFFSET: i64 = -736;

/// 参数窗在上一块中的起点 `2048 − 736`。
const PREVIOUS_TAIL: usize = 1312;

/// [`AjocDataPoints::Two`] 的第二个数据点的起始时隙，即参数窗 32 个时隙的中点（ADR-0014 第 2 条）。
const SECOND_POINT_SLOT: u8 = 16;

/// 一个 QMF 时隙的采样数。
const SLOT_SAMPLES: usize = 64;

/// [`AjocParameterCoding::smoothing`] 的上限（ADR-0017 第 5 条）。
const MAX_DRY_SMOOTHING: u8 = 15;

/// 每帧的输入采样数。
const HOP: u64 = 2048;

/// 归一化 PCM 的 1.0 满幅对应 32768 个 ASF 时域幅度单位，与单声道相同。
const ASF_UNITS_PER_FULL_SCALE: f64 = 32_768.0;

const _: () = assert!(PREVIOUS_TAIL as i64 + PARAMETER_WINDOW_OFFSET == 576);
const _: () = assert!(SECOND_POINT_SLOT as usize * SLOT_SAMPLES * 2 == PARAMETER_WINDOW);

/// 参数带数的取法（ADR-0012 第 2 条）。一条流的所有对象、所有帧使用同一带数。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AjocBandSelection {
    /// 使用给定的表 78 带数。
    Fixed(AjocBands),
    /// 只用于恒定码率。目标码率、核心配置、比例因子上限和参数写法与某个已验收档位逐项相同时取该档位的带数，
    /// 其余取 23 带。实际写出的带数见 [`AjocRecord::bands`]。
    Automatic,
}

impl Default for AjocBandSelection {
    fn default() -> Self {
        Self::Fixed(AjocBands::FULL)
    }
}

impl From<AjocBands> for AjocBandSelection {
    fn from(bands: AjocBands) -> Self {
        Self::Fixed(bands)
    }
}

/// 自动选带的一个已验收档位：编码设置逐项相同、上混对象不多于 `max_objects` 个时取 `bands` 个参数带。
#[derive(Debug, Clone, Copy)]
struct AcceptedBands {
    /// 验收场景覆盖的对象数上限（ADR-0018 第 4 条）。
    max_objects: usize,
    bit_rate: u32,
    /// 已登记的档位都用统一偏移（ADR-0019 第 3 条）。
    allocation: CoreAllocation,
    aspx: bool,
    lfe: bool,
    scale_factor: u8,
    sparse: bool,
    absent_objects: bool,
    quantization: AjocQuantization,
    data_points: AjocDataPoints,
    decorrelators: u8,
    reduce_bands: bool,
    smoothing: u8,
    dependency: FrameDependency,
    bands: usize,
}

/// ADR-0012 的首个自动选带档位，也是后续逐项比较的参照配置。
const SIMPLE_128: AcceptedBands = AcceptedBands {
    max_objects: MAX_AJOC_OBJECTS,
    bit_rate: 128_000,
    allocation: CoreAllocation::Uniform,
    aspx: false,
    lfe: false,
    scale_factor: 160,
    sparse: false,
    absent_objects: false,
    quantization: AjocQuantization::Fine,
    data_points: AjocDataPoints::One,
    decorrelators: 0,
    reduce_bands: false,
    smoothing: 0,
    dependency: FrameDependency::NONE,
    bands: 7,
};

/// ADR-0012 实解了该日程的 SIMPLE 和 A-SPX。改变间隔或单独关掉一项均需重新比较。
const LINKED_24: FrameDependency = FrameDependency {
    iframe_interval: NonZeroU32::new(24).unwrap(),
    time_differential: true,
    oamd_reuse: true,
};

/// ADR-0012「补充验证」逐项登记的配置。各字段（含跨帧写法）均须精确匹配。
const ACCEPTED_BANDS: [AcceptedBands; 7] = [
    SIMPLE_128,
    AcceptedBands {
        aspx: true,
        ..SIMPLE_128
    },
    AcceptedBands {
        lfe: true,
        sparse: true,
        ..SIMPLE_128
    },
    AcceptedBands {
        aspx: true,
        sparse: true,
        ..SIMPLE_128
    },
    AcceptedBands {
        bit_rate: 192_000,
        aspx: true,
        lfe: true,
        ..SIMPLE_128
    },
    AcceptedBands {
        dependency: LINKED_24,
        ..SIMPLE_128
    },
    AcceptedBands {
        aspx: true,
        dependency: LINKED_24,
        ..SIMPLE_128
    },
];

impl AcceptedBands {
    /// 恒定码率 `rate` 下上混 `objects` 个对象的编码设置是否属于本档位。动态核心由构造时的检查保证。
    /// `md_compat` 不改变音频和参数，不参与比较（ADR-0018 第 4 条）。
    fn covers(&self, config: &AjocConfig, rate: ConstantBitRate, objects: usize) -> bool {
        objects <= self.max_objects
            && self.bit_rate == rate.bit_rate()
            && self.allocation == config.allocation
            && self.aspx == config.aspx
            && self.lfe == config.lfe
            && self.scale_factor == config.scale_factor
            && self.sparse == config.parameters.sparse
            && self.absent_objects == config.parameters.absent_objects
            && self.quantization == config.parameters.quantization
            && self.data_points == config.parameters.data_points
            && self.decorrelators == config.parameters.decorrelators
            && self.reduce_bands == config.parameters.reduce_bands
            && self.smoothing == config.parameters.smoothing
            && self.dependency == config.dependency
    }
}

/// 跨帧依赖的写法（ADR-0012）。[`Self::NONE`] 即帧内参数写法，输出不变。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FrameDependency {
    /// I 帧候选间隔 N：第 0、1 帧和其后帧号为 N 的整数倍的帧请求随机访问入口。上混 OAMD 需要前值时，
    /// 该帧仍写作依赖帧，请求顺延到其后第一个能独立建立状态的帧；顺延期间遇到的候选合并，之后的候选仍按原帧号计算
    /// （第 4 条）。实际写出的入口见 [`AjocRecord::iframes`]。
    pub iframe_interval: NonZeroU32,
    /// 依赖帧写 `ajoc_b_nodt = 0`：上一帧存在的对象逐行取频率差分与时间差分中较短者，上一帧缺席的对象只用频率差分
    /// （第 4 条）。I 帧不受影响。
    pub time_differential: bool,
    /// 核心与上混两份 OAMD 的每个块在复用标志可写、且整组属性与同一对象上一个有效块相同时复用；依赖帧省去全部块后
    /// 各对象的时序、增益和位置轨迹都不变时，最多连续五帧写 `num_obj_info_blocks = 0`（第 5 条）。
    pub oamd_reuse: bool,
}

impl FrameDependency {
    /// 帧内参数写法：每帧请求入口，只有上混 OAMD 需要前值的帧写作依赖帧；依赖帧的 A-JOC 参数也只用频率差分，
    /// 两份 OAMD 写出全部块且不复用。
    pub const NONE: Self = Self {
        iframe_interval: NonZeroU32::MIN,
        time_differential: false,
        oamd_reuse: false,
    };
}

impl Default for FrameDependency {
    fn default() -> Self {
        Self::NONE
    }
}

/// 每帧 dry 参数的数据点（ADR-0014 第 2 条）。两种写法都从起始时隙起一步切换，不做斜坡插值。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum AjocDataPoints {
    /// 一个数据点，从时隙 0 起生效，按整个参数窗估计，即 ADR-0008 的写法。
    #[default]
    One,
    /// 两个数据点，分别从时隙 0 和 16 起生效，各按参数窗的前后一半估计（ADR-0014 第 2、4 条）。两个数据点共用
    /// 各对象的带数、量化方式和稀疏掩码；第二个数据点在 I 帧只用频率差分，在依赖帧可对第一个数据点做时间差分。
    Two,
}

/// A-JOC dry 参数的写法（ADR-0012）。[`Self::DENSE`] 即 ADR-0008 的写法。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct AjocParameterCoding {
    /// 所有对象、所有帧共用的参数带数，或恒定码率下的自动选择。dry 估计和核心误差按表 28 的对应列累加。
    pub bands: AjocBandSelection,
    /// 某对象省略零行省下的位数多于掩码位数时写稀疏矩阵（ADR-0012 第 3 条）。
    pub sparse: bool,
    /// 本帧与上一正式帧的 dry 行全为零的对象写作缺席（ADR-0012 第 3 条）。
    pub absent_objects: bool,
    /// 所有对象、所有帧共用的 dry 量化方式（ADR-0013 第 2 条）。粗量化时 dry 估计取表 29 的最近级。
    pub quantization: AjocQuantization,
    /// 每帧的数据点（ADR-0014 第 2 条）。两个数据点时，稀疏矩阵只省略两个数据点都为零的行，缺席要求对象在本帧
    /// 和上一正式帧的每个数据点都为零。
    pub data_points: AjocDataPoints,
    /// 每帧写出的去相关器个数 `ajoc_num_decorr`，0–3（ADR-0015 第 2、4 条）。0 时不写 wet 子矩阵，即 ADR-0014 及
    /// 以前的写法；1–3 时按 dry 未能恢复的对象二阶矩估计各对象的 wet 参数。wet 与 dry 共用带数、量化方式、数据点、
    /// 稀疏掩码和缺席标志：稀疏矩阵也省略 wet 零行，缺席还要求对象的 wet 行全为零。
    pub decorrelators: u8,
    /// 逐对象、逐帧的无损带数约简（ADR-0016 第 2 条）。参数仍按 `bands` 估计和量化；写帧器为每个存在的对象取能逐子带
    /// 不变地表示其各行、写出位数最少的带数，解码结果不变。不能与去相关器同用。已验收的自动选带档位都不约简，所以与
    /// [`AjocBandSelection::Automatic`] 合用时取 23 带。
    pub reduce_bands: bool,
    /// dry 估计的时间平滑强度 n，0–15（ADR-0017 第 2 条）。0 为不平滑，即 ADR-0016 及以前的估计。n > 0 时各参数带的
    /// 二阶矩按每帧前值权重 n/(n + 1) 递归平均，方差相当于 2n + 1 帧的平均；元数据改变时整体重置，能量相差超过 4 倍的
    /// 参数带单独重置。只改变估计，不改变码流语法。写去相关器时 wet 估计所用的对象二阶矩同样平滑。已验收的自动选带
    /// 档位都不平滑，所以与 [`AjocBandSelection::Automatic`] 合用时取 23 带。
    pub smoothing: u8,
}

impl AjocParameterCoding {
    /// ADR-0008 的写法：23 个参数带、稠密矩阵、细量化，全部对象存在，每帧一个数据点，不写去相关器，不约简带数，
    /// 估计不做时间平滑。
    pub const DENSE: Self = Self {
        bands: AjocBandSelection::Fixed(AjocBands::FULL),
        sparse: false,
        absent_objects: false,
        quantization: AjocQuantization::Fine,
        data_points: AjocDataPoints::One,
        decorrelators: 0,
        reduce_bands: false,
        smoothing: 0,
    };
}

impl Default for AjocParameterCoding {
    fn default() -> Self {
        Self::DENSE
    }
}

/// A-JOC 的编码设置。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AjocConfig {
    /// 核心的写法：ADR-0008 的静态 5.0 核心，或 ADR-0009 及 ADR-0020 的动态核心。
    pub downmix: AjocDownmix,
    /// 动态核心改用 ADR-0009 的最小 A-SPX。只能与 [`AjocDownmix::Dynamic`] 同用。
    pub aspx: bool,
    /// 加入 ADR-0010 的一路独立 LFE。只能与 [`AjocDownmix::Dynamic`] 同用；开启后 [`FiveChannelAjocEncoder::push`] 在对象片段之后
    /// 再接一段 LFE。
    pub lfe: bool,
    /// 核心各路的块自适应比例因子上限。沿用单声道的验收配置 160 和 136。
    pub scale_factor: u8,
    /// 单个 `raw_ac4_frame` 的字节上限。
    pub frame_limit_bytes: usize,
    /// 增益渐变的写法：[`GainRamps::Reject`] 或 [`GainRamps::RPlusOneSteps`]。
    pub gain_ramps: GainRamps,
    /// 码率模式：固定量化，或 ADR-0011 的恒定码率。恒定码率只能与 [`AjocDownmix::Dynamic`] 同用，
    /// 最大计划帧长不得超过 [`Self::frame_limit_bytes`]。
    pub rate: RateControl,
    /// 恒定码率下全带核心比例因子的分配：ADR-0011 的统一偏移，或 ADR-0019 的帧内余量细化。
    /// [`CoreAllocation::Uniform`] 以外的分配只能与 [`RateControl::Constant`] 同用。
    pub allocation: CoreAllocation,
    /// A-JOC dry 参数的写法（ADR-0012）。[`AjocParameterCoding::DENSE`] 以外的写法只能与
    /// [`AjocDownmix::Dynamic`] 同用；[`AjocBandSelection::Automatic`] 还须选用恒定码率。
    pub parameters: AjocParameterCoding,
    /// 入口间隔、时间差分与 OAMD 复用（ADR-0012）。[`FrameDependency::NONE`] 以外的写法只能与
    /// [`AjocDownmix::Dynamic`] 同用。
    pub dependency: FrameDependency,
    /// presentation 的 `md_compat`（ADR-0018 第 3 条）。[`MdCompat::Minimum`] 以外的写法只能与
    /// [`AjocDownmix::Dynamic`] 同用。实际写出的值见 [`AjocRecord::md_compat`]。
    pub md_compat: MdCompat,
}

/// 恒定码率下全带核心比例因子的分配（ADR-0011 第 3 条，ADR-0019 第 2 条）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum CoreAllocation {
    /// 各路统一加最小可行偏移 `Δ_k`（ADR-0011 第 3 条）。
    #[default]
    Uniform,
    /// 先求统一偏移 `Δ_k`。`Δ_k > 0` 且该帧仍有填充时，按细化一步减少的谱域平方误差占本路能量的比例从大到小逐路
    /// 改用 `Δ_k − 1`，重算 dry 后整帧放得下才接受，每路至多一步（ADR-0019 第 2 条）。只用于恒定码率。
    RefineWithFill,
}

/// 恒定码率下一帧的量化变化与填充（ADR-0011 第 3 条）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConstantRateFrame<const N: usize = AJOC_CORE_CHANNELS> {
    /// 各路核心比例因子统一加的偏移 `Δ_k`，相加时饱和到 255。
    pub scale_factor_offset: u8,
    /// 余量细化后改用 `Δ_k − 1` 的声道，按布局列序排列；统一偏移时全为假（ADR-0019 第 4 条）。
    pub refined_channels: [bool; N],
    /// 最后一个子流之后补齐的 `fill_area` 字节数。
    pub fill_bytes: usize,
}

/// 固定增益的对象独占核心声道时，已写 dry 系数对目标呈现电平的预测偏差（ADR-0008 第 6 条）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AjocGainDeviation {
    /// 对象序号，从 0 起。
    pub object: usize,
    /// 此对象的 OAMD 增益（dB）。
    pub gain_db: i8,
    /// 首个检出该偏差的帧号，从 0 起。
    pub first_frame: u64,
    /// 预测的有符号电平差，单位 dB，正值表示偏响。
    pub predicted_db: f64,
}

/// 编码时间记录和超出 ±0.10 dB 的固定锚点增益诊断（ADR-0002 第 1 条、ADR-0008 第 6 条）。
#[derive(Debug, Clone, PartialEq)]
pub struct AjocRecord<const N: usize = AJOC_CORE_CHANNELS> {
    /// 核心首个分析窗相对输入采样 0 的起点。
    pub first_window_start: i64,
    /// 核心的总延迟 `D`，与单声道相同。
    pub delay: u64,
    /// OAMD 的帧原点 `Δ`，与直接对象相同。
    pub frame_origin: i64,
    /// 第 0 帧参数窗的起点：第 i 帧的参数窗从输入采样 `i × 2048 + parameter_window_start` 起算。
    pub parameter_window_start: i64,
    /// 每个对象的输入采样数 `N`。
    pub input_samples: u64,
    /// 写出的帧数。
    pub frames: u64,
    /// 每个对象与增益组合只报告一次，按首次检出的顺序排列。
    pub gain_deviations: Vec<AjocGainDeviation>,
    /// 恒定码率时逐帧的比例因子偏移和填充字节数，固定量化时为空。
    pub constant_rate: Vec<ConstantRateFrame<N>>,
    /// 编码设置给出的 dry 参数写法。
    pub parameters: AjocParameterCoding,
    /// 实际写出的参数带数：固定带数，或自动选带取到的档位带数，未登记的配置为 23 带。
    pub bands: AjocBands,
    /// 逐帧写出的 dry 码字位数，含依赖帧各行的 `diff_type`，不含 `ajoc_ctrl_info` 与 `ajoc_b_nodt` 等控制字段
    /// （ADR-0012 第 6 条）。
    pub dry_bits: Vec<usize>,
    /// 逐帧写出的 wet 码字位数，口径同 [`Self::dry_bits`]，不含去相关器个数、启用标志和稀疏掩码；不写去相关器时
    /// 各帧为 0（ADR-0015 第 5 条）。
    pub wet_bits: Vec<usize>,
    /// 逐帧以少于 [`Self::bands`] 的带数写出的存在对象数（ADR-0016 第 4 条）；不约简带数时各帧为 0。
    pub reduced_objects: Vec<usize>,
    /// 逐帧各数据点沿用前值平滑的参数带数之和，只计本段下混有能量的带（ADR-0017 第 5 条）；不平滑时各帧为 0。
    pub smoothed_bands: Vec<usize>,
    /// 编码设置给出的跨帧依赖写法。
    pub dependency: FrameDependency,
    /// 实际写出的 I 帧的帧号，从 0 起递增。即 TOC `b_iframe_global = 1` 的帧，也是 MP4 的同步样本（ADR-0012 第 4 条）。
    pub iframes: Vec<u64>,
    /// 各帧 TOC 和 dac4 写出的 `md_compat`，也是 MIME codecs 参数的末段（ADR-0018 第 3 条）。
    pub md_compat: u8,
}

/// 一个节目采样在 MP4 媒体时间轴两侧的实际 I 帧，帧号从 0 起。见 [`AjocRecord::iframe_bounds`]。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IFrameBounds {
    /// 媒体起点小于或等于目标的最后一个入口。逐采样复现连续解码的波形可能需要更早的预卷。
    pub at_or_before: u64,
    /// 媒体起点大于或等于目标的第一个入口。目标超过末个入口时为 `None`。
    pub at_or_after: Option<u64>,
}

impl<const N: usize> AjocRecord<N> {
    /// 按原始输入节目的整数采样查询分段或编辑点两侧的实际入口（ADR-0012「分段和编辑点」）。
    /// 对于 `0 <= sample < input_samples`，MP4 媒体坐标为 `delay + sample`，第 k 帧从 `k × 2048` 开始。
    /// 恰好落在入口时两侧为同一帧。空节目、节目末端及之后的坐标返回 `None`。
    #[must_use]
    pub fn iframe_bounds(&self, sample: u64) -> Option<IFrameBounds> {
        if sample >= self.input_samples {
            return None;
        }
        // 两个 u64 的和与帧号乘 2048 的积都能在 u128 中精确表示。
        let media_sample = u128::from(self.delay).saturating_add(u128::from(sample));
        let (before, after) = match self.iframes.binary_search_by_key(&media_sample, |&k| {
            u128::from(k).saturating_mul(u128::from(HOP))
        }) {
            Ok(index) => (index, index),
            Err(next) => (next.checked_sub(1)?, next),
        };
        Some(IFrameBounds {
            at_or_before: *self.iframes.get(before)?,
            at_or_after: self.iframes.get(after).copied(),
        })
    }
}

/// 一路信号的上一块和当前块，单位为 ASF 时域幅度。
#[derive(Debug)]
struct Signal {
    previous: Box<[f64; LONG_BLOCK_LINES]>,
    current: Box<[f64; LONG_BLOCK_LINES]>,
}

impl Signal {
    fn new() -> Self {
        Self {
            previous: Box::new([0.0; LONG_BLOCK_LINES]),
            current: Box::new([0.0; LONG_BLOCK_LINES]),
        }
    }

    /// 两块拼成的长块。
    fn block(&self) -> [f64; LONG_BLOCK_WINDOW] {
        let mut block = [0.0; LONG_BLOCK_WINDOW];
        let (first, second) = block.split_at_mut(LONG_BLOCK_LINES);
        first.copy_from_slice(self.previous.as_slice());
        second.copy_from_slice(self.current.as_slice());
        block
    }

    /// 本帧的参数窗：上一块的后 736 个采样接当前块的前 1312 个。
    fn parameter_window(&self) -> Box<[f64; PARAMETER_WINDOW]> {
        let mut window = Box::new([0.0; PARAMETER_WINDOW]);
        let tail = self.previous.get(PREVIOUS_TAIL..).expect("块长 2048");
        let (first, second) = window.split_at_mut(tail.len());
        first.copy_from_slice(tail);
        second.copy_from_slice(self.current.get(..second.len()).expect("块长 2048"));
        window
    }

    /// 当前块成为上一块，新的当前块清零。
    fn advance(&mut self) {
        core::mem::swap(&mut self.previous, &mut self.current);
        self.current.fill(0.0);
    }
}

/// ADR-0010 的独立 LFE：块缓冲和 ADR-0005 第 4 条的输入预检。
#[derive(Debug)]
struct LfeInput {
    signal: Signal,
    check: LfeBandCheck,
}

/// 不改变原有 `AjocConfig` 布局的整片选项。默认使用固定声像，不额外回放候选。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AjocOptions {
    pub routing: AjocRouting,
    pub estimate_quality: bool,
    /// 未指定时只按编码能力和请求的等级校验。指定后只允许有完整播放证据的布局。
    pub playback: Option<crate::PlaybackTarget>,
}

impl AjocOptions {
    /// 先执行 TS103190-2:v1.3.1:6.3.2.2.3 的等级检查，再执行可选实解约束。
    pub(crate) fn resolve_level(
        self,
        config: &AjocConfig,
        layout: AjocCoreLayout,
        objects: usize,
    ) -> Result<u8> {
        let md_compat = config.md_compat.resolve(config.downmix, layout, objects)?;
        if let Some(target) = self.playback {
            let profile = crate::AjocPlayback {
                downmix: config.downmix,
                layout,
                objects,
                md_compat,
                aspx: config.aspx,
                lfe: config.lfe,
            };
            let status = profile.status(target);
            if status != crate::PlaybackStatus::Audible {
                return Err(Error::PlaybackUnavailable {
                    target,
                    profile,
                    status,
                });
            }
        }
        Ok(md_compat)
    }
}

/// [`AjocEncoder::finish_analyzed`] 返回的附加记录。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AjocAnalysis {
    pub routing: Option<RoutingReport>,
    pub quality: Option<QualityEstimate>,
}

/// A-JOC 对象编码器。N 是整个节目使用的全带核心列数。
/// 静态核心只接受 5，动态核心接受 5、7、9、11。列序见 [`AjocCoreLayout::positions`]。
/// 用 [`Self::push`] 按对象顺序送入等长的 PCM 片段，最后调用 [`Self::finish`]。
///
/// 任一调用返回错误后，编码器的状态不再对应已送入的输入，应当丢弃；此前返回的帧仍然有效。
#[derive(Debug)]
pub struct AjocEncoder<const N: usize> {
    config: AjocConfig,
    schedule: ObjectSchedule,
    mdct: LongFrameMdct,
    downmix: StaticDownmix<N>,
    router: Option<Router<N>>,
    scorer: Option<Scorer<N>>,
    layout: AjocCoreLayout,
    estimator: DryMatrixEstimator<N>,
    /// 开启时间平滑时的二阶矩平滑器（ADR-0017 第 2 条）。
    smoother: Option<MomentSmoother<N>>,
    /// 开启 A-SPX 时的包络估计器。
    aspx: Option<AspxEnvelopeEstimator<N>>,
    /// 开启 LFE 时的输入。
    lfe: Option<LfeInput>,
    objects: Vec<Signal>,
    core: [Signal; N],
    /// 当前块已填入的采样数，各对象相同。
    filled: usize,
    counter: SequenceCounter,
    input_samples: u64,
    frames: u64,
    gain_deviations: Vec<AjocGainDeviation>,
    constant_rate: Vec<ConstantRateFrame<N>>,
    /// 实际写出的参数带数，构造时确定。
    bands: AjocBands,
    /// 上一正式帧中各对象在每个数据点的 dry 行和 wet 行是否全为零，决定本帧能否写作缺席。首帧之前没有前帧，全为假。
    silent: Vec<bool>,
    dry_bits: Vec<usize>,
    wet_bits: Vec<usize>,
    /// 写去相关器时的 wet 估计模型（ADR-0015 第 4 条）。
    wet: Option<WetModel>,
    /// 有尚未写出的入口请求（ADR-0012 第 4 条）。
    entry_pending: bool,
    /// 解码端在上一正式帧之后的 dry 前值：存在对象为最后一个数据点按所写带数还原的索引，带外为零点；缺席对象为
    /// `None`。首帧之前为空。
    previous_dry: Vec<Option<AjocDryRow<N>>>,
    /// 上一正式帧各对象写出的带数，与 `previous_dry` 同序；缺席对象取流的带数（ADR-0016 第 3、4 条）。
    previous_bands: Vec<AjocBands>,
    /// 逐帧以少于流带数的带数写出的对象数（ADR-0016 第 4 条）。
    reduced_objects: Vec<usize>,
    /// 逐帧沿用前值平滑的参数带数（ADR-0017 第 5 条）。
    smoothed_bands: Vec<usize>,
    /// 同 `previous_dry`，wet 行的前值（ADR-0015 第 3 条）。不写去相关器时总为空。
    previous_wet: Vec<Option<AjocWetRow>>,
    /// 核心与上混两份 OAMD 的复用参照，首帧之前为 `None`（ADR-0012 第 5 条）。
    core_history: Option<OamdHistory>,
    upmix_history: Option<OamdHistory>,
    iframes: Vec<u64>,
    playback: Option<crate::PlaybackTarget>,
    /// 写出的 `md_compat`，构造时确定。
    md_compat: u8,
    /// 测试用：逐帧选定的 dry 索引。
    #[cfg(test)]
    committed_dry: CommittedDry<N>,
}

/// 保持 五路 A-JOC 的默认布局和构造入口。
pub type FiveChannelAjocEncoder = AjocEncoder<AJOC_CORE_CHANNELS>;

impl<const N: usize> AjocEncoder<N> {
    /// 按 `config` 和每个对象的元数据构造编码器。`objects` 的顺序即对象在帧中的顺序。
    ///
    /// # Errors
    ///
    /// - 增益渐变用了 [`GainRamps::RSteps`]：[`Error::GainRampsUnsupported`]。
    /// - 静态核心开启 A-SPX：[`Error::AspxNeedsDynamicCore`]。
    /// - 静态核心开启 LFE：[`Error::LfeNeedsDynamicCore`]。
    /// - 静态核心选用恒定码率：[`Error::ConstantRateNeedsDynamicCore`]。
    /// - 静态核心选用 ADR-0008 以外的 dry 参数写法：[`Error::ParameterCodingNeedsDynamicCore`]。
    /// - 去相关器多于 3 个：[`Error::UnsupportedDecorrelatorCount`]。
    /// - 带数约简与去相关器同用：[`Error::AjocBandReductionWithDecorrelators`]。
    /// - 时间平滑强度大于 15：[`Error::UnsupportedDrySmoothing`]。
    /// - 静态核心选用 [`FrameDependency::NONE`] 以外的跨帧写法：[`Error::FrameDependencyNeedsDynamicCore`]。
    /// - 不支持的布局：[`Error::UnsupportedAjocCoreChannels`]。
    /// - 静态核心指定 `md_compat`：[`Error::MdCompatNeedsDynamicCore`]。
    /// - 固定量化请求自动选带：[`Error::AutomaticBandsNeedConstantRate`]。
    /// - 固定量化选用统一偏移以外的分配：[`Error::CoreAllocationNeedsConstantRate`]。
    /// - 恒定码率的最大计划帧长超过 `frame_limit_bytes`：[`Error::ConstantRateExceedsFrameLimit`]。
    /// - 对象数超出核心的上限 [`AjocDownmix::max_objects`]：[`Error::UnsupportedObjectCount`]。
    /// - 指定的 `md_compat` 不能标示这些对象：[`Error::UnsupportedMdCompat`]。
    /// - 元数据超出能力描述或无法排块：[`Error::Metadata`]。
    /// - `frame_limit_bytes` 换算成位数时溢出：[`Error::CapacityTooLarge`]。
    pub fn new(config: AjocConfig, objects: &[ObjectMetadata]) -> Result<Self> {
        Self::with_routing(config, objects, AjocRouting::Fixed)
    }

    /// 保持全片布局不变，允许使用自适应对象分配。
    ///
    /// # Errors
    ///
    /// 静态核心请求自适应分配时返回 [`Error::AdaptiveRoutingNeedsDynamicCore`]。其他错误同 [`Self::new`]。
    pub fn with_routing(
        config: AjocConfig,
        objects: &[ObjectMetadata],
        routing: AjocRouting,
    ) -> Result<Self> {
        Self::with_options(
            config,
            objects,
            AjocOptions {
                routing,
                ..AjocOptions::default()
            },
        )
    }

    /// 按显式分配和评分选项创建编码器。评分不改变码流，使用最终选定的量化谱和矩阵。
    ///
    /// # Errors
    ///
    /// 与 [`Self::with_routing`] 相同。
    pub fn with_options(
        config: AjocConfig,
        objects: &[ObjectMetadata],
        options: AjocOptions,
    ) -> Result<Self> {
        let routing = options.routing;
        if routing == AjocRouting::Adaptive && config.downmix != AjocDownmix::Dynamic {
            return Err(Error::AdaptiveRoutingNeedsDynamicCore);
        }
        let layout = AjocCoreLayout::new(N)?;
        if config.downmix == AjocDownmix::Static && layout != AjocCoreLayout::Five {
            return Err(Error::UnsupportedAjocCoreChannels { channels: N });
        }
        if config.gain_ramps == GainRamps::RSteps {
            return Err(Error::GainRampsUnsupported);
        }
        if config.aspx && config.downmix != AjocDownmix::Dynamic {
            return Err(Error::AspxNeedsDynamicCore);
        }
        if config.lfe && config.downmix != AjocDownmix::Dynamic {
            return Err(Error::LfeNeedsDynamicCore);
        }
        if config.parameters != AjocParameterCoding::DENSE && config.downmix != AjocDownmix::Dynamic
        {
            return Err(Error::ParameterCodingNeedsDynamicCore);
        }
        let decorrelators = config.parameters.decorrelators;
        if usize::from(decorrelators) > ENCODER_DECORRELATORS {
            return Err(Error::UnsupportedDecorrelatorCount {
                decorrelators,
                max: ENCODER_DECORRELATORS,
            });
        }
        if config.parameters.reduce_bands && decorrelators > 0 {
            return Err(Error::AjocBandReductionWithDecorrelators);
        }
        let smoothing = config.parameters.smoothing;
        if smoothing > MAX_DRY_SMOOTHING {
            return Err(Error::UnsupportedDrySmoothing {
                smoothing,
                max: MAX_DRY_SMOOTHING,
            });
        }
        if config.dependency != FrameDependency::NONE && config.downmix != AjocDownmix::Dynamic {
            return Err(Error::FrameDependencyNeedsDynamicCore);
        }
        if config.md_compat != MdCompat::Minimum && config.downmix != AjocDownmix::Dynamic {
            return Err(Error::MdCompatNeedsDynamicCore);
        }
        match config.rate {
            RateControl::Constant(rate) => {
                if config.downmix != AjocDownmix::Dynamic {
                    return Err(Error::ConstantRateNeedsDynamicCore);
                }
                if rate.max_frame_bytes() > config.frame_limit_bytes {
                    return Err(Error::ConstantRateExceedsFrameLimit {
                        frame_bytes: rate.max_frame_bytes(),
                        limit_bytes: config.frame_limit_bytes,
                    });
                }
            }
            RateControl::Fixed if config.allocation != CoreAllocation::Uniform => {
                return Err(Error::CoreAllocationNeedsConstantRate);
            }
            RateControl::Fixed => {}
        }
        let bands = written_bands_for(&config, objects.len(), layout)?;
        BitWriter::new(config.frame_limit_bytes)?;
        let schedule = ObjectSchedule::with_object_limit(
            objects,
            config.gain_ramps,
            config.downmix.max_objects(),
        )?;
        let md_compat = options.resolve_level(&config, layout, objects.len())?;
        let wet = (decorrelators > 0).then(|| WetModel::new(usize::from(decorrelators), bands));
        let estimator = DryMatrixEstimator::new(objects.len(), bands);
        let segments = match config.parameters.data_points {
            AjocDataPoints::One => 1,
            AjocDataPoints::Two => 2,
        };
        Ok(Self {
            config,
            schedule,
            mdct: LongFrameMdct::new(),
            downmix: StaticDownmix::new(objects.len()),
            scorer: options
                .estimate_quality
                .then(|| Scorer::new(objects.len(), bands, decorrelators)),
            router: (routing == AjocRouting::Adaptive)
                .then(|| Router::new(objects.len(), config.rate)),
            layout,
            // wet 估计还需要对象之间的二阶矩（ADR-0015 第 4 条）。
            estimator: if wet.is_some() {
                estimator.with_object_covariance()
            } else {
                estimator
            },
            smoother: (smoothing > 0).then(|| MomentSmoother::new(smoothing, segments, bands)),
            aspx: config.aspx.then(AspxEnvelopeEstimator::new),
            lfe: config.lfe.then(|| LfeInput {
                signal: Signal::new(),
                check: LfeBandCheck::default(),
            }),
            objects: objects.iter().map(|_| Signal::new()).collect(),
            core: core::array::from_fn(|_| Signal::new()),
            filled: 0,
            counter: SequenceCounter::FIRST,
            input_samples: 0,
            frames: 0,
            gain_deviations: Vec::new(),
            constant_rate: Vec::new(),
            bands,
            silent: vec![false; objects.len()],
            dry_bits: Vec::new(),
            wet_bits: Vec::new(),
            wet,
            entry_pending: false,
            previous_dry: Vec::new(),
            previous_bands: Vec::new(),
            reduced_objects: Vec::new(),
            smoothed_bands: Vec::new(),
            previous_wet: Vec::new(),
            core_history: None,
            upmix_history: None,
            iframes: Vec::new(),
            playback: options.playback,
            md_compat,
            #[cfg(test)]
            committed_dry: Vec::new(),
        })
    }

    /// 已完成块的分配统计。固定声像模式返回 `None`。
    #[must_use]
    pub fn routing_report(&self) -> Option<RoutingReport> {
        self.router.as_ref().map(|r| r.report)
    }

    /// 对象数。
    #[must_use]
    pub fn objects(&self) -> usize {
        self.objects.len()
    }

    /// 已写出的原始帧数。
    #[must_use]
    pub const fn frames_written(&self) -> u64 {
        self.frames
    }

    /// 在已知输入长度时提前校验事件起点。流式输入结束时还会按实收采样数校验。
    ///
    /// # Errors
    ///
    /// 事件起点超出输入范围时返回 [`Error::Metadata`]，详见 [`ObjectSchedule::check_events_within`]。
    pub fn check_events_within(&self, input_samples: u64) -> Result<()> {
        self.schedule.check_events_within(input_samples)
    }

    /// 在已知节目长度时，提前校验事件范围和可选播放目标的整片时序。
    /// 例程在读取音频前调用。排空时还会按真正写出的入口复核。
    ///
    /// # Errors
    ///
    /// 包括事件越界、DRP 显式对象模式无法保留完整的 MP4 时长或起播区间不足。
    pub fn check_program_length(&self, input_samples: u64) -> Result<()> {
        self.check_events_within(input_samples)?;
        if let Some(target @ crate::PlaybackTarget::Drp43Objects) = self.playback {
            // 第 1 帧一定请求入口。只要尚未得到入口，后续每帧继续请求，和间隔设置无关。
            let needed = MONO_DELAY.saturating_add(input_samples).div_ceil(HOP);
            let second = (1..needed).find(|k| writes_iframe(true, &self.schedule.frame(*k)));
            target.check_timing(input_samples, second)?;
        }
        Ok(())
    }

    /// 送入一段归一化 PCM（1.0 为数字满幅），每个对象一段，开启 LFE 时最后再接一段 LFE，长度相同。
    /// 返回这段输入完成的帧，可能为空。
    ///
    /// # Errors
    ///
    /// - 片段数与对象数不同，或片段长度不同：[`Error::ObjectInputMismatch`]；开启 LFE 时为 [`Error::LfeInputMismatch`]。
    /// - 采样不是有限值：[`Error::NonFiniteObjectSample`]、[`Error::NonFiniteLfeSample`]。
    /// - LFE 预检不通过：[`Error::LfeOutOfBand`]。
    /// - 量化或写帧出错：见 [`LongFrameSpectrum::quantize`] 与 [`write_ajoc_frame`]。
    pub fn push(&mut self, samples: &[&[f32]]) -> Result<Vec<Vec<u8>>> {
        let objects = self.objects.len();
        let slices = objects.saturating_add(usize::from(self.lfe.is_some()));
        let length = samples.first().map_or(0, |pcm| pcm.len());
        if samples.len() != slices || samples.iter().any(|pcm| pcm.len() != length) {
            let slices = samples.len();
            return Err(if self.lfe.is_some() {
                Error::LfeInputMismatch { objects, slices }
            } else {
                Error::ObjectInputMismatch { objects, slices }
            });
        }
        let (object_samples, lfe_samples) = samples.split_at(objects);
        let mut frames = Vec::new();
        let mut offset = 0;
        while offset < length {
            let take = LONG_BLOCK_LINES
                .saturating_sub(self.filled)
                .min(length.saturating_sub(offset));
            let end = offset.saturating_add(take);
            for (object, (signal, pcm)) in self.objects.iter_mut().zip(object_samples).enumerate() {
                let piece = pcm.get(offset..end).expect("片段长度已核对");
                let slots = signal.current.iter_mut().skip(self.filled);
                for (index, (slot, sample)) in slots.zip(piece).enumerate() {
                    if !sample.is_finite() {
                        let index = u64::try_from(index).unwrap_or(u64::MAX);
                        return Err(Error::NonFiniteObjectSample {
                            object,
                            sample: self.input_samples.saturating_add(index),
                        });
                    }
                    *slot = f64::from(*sample) * ASF_UNITS_PER_FULL_SCALE;
                }
            }
            if let (Some(lfe), Some(pcm)) = (&mut self.lfe, lfe_samples.first()) {
                let piece = pcm.get(offset..end).expect("片段长度已核对");
                let slots = lfe.signal.current.iter_mut().skip(self.filled);
                for (index, (slot, sample)) in slots.zip(piece).enumerate() {
                    if !sample.is_finite() {
                        let index = u64::try_from(index).unwrap_or(u64::MAX);
                        return Err(Error::NonFiniteLfeSample {
                            sample: self.input_samples.saturating_add(index),
                        });
                    }
                    *slot = f64::from(*sample) * ASF_UNITS_PER_FULL_SCALE;
                    lfe.check.push(f64::from(*sample));
                }
            }
            self.filled = self.filled.saturating_add(take);
            self.input_samples = self
                .input_samples
                .saturating_add(u64::try_from(take).unwrap_or(u64::MAX));
            offset = end;
            if self.filled == LONG_BLOCK_LINES {
                // 本帧 LFE 分析窗的输入已经齐全，不需要末尾延拓。
                if let Some(lfe) = &mut self.lfe {
                    lfe.check.check_next(&self.mdct)?;
                }
                frames.push(self.encode_frame()?);
            }
        }
        Ok(frames)
    }

    /// 结束输入：补零并排空重叠，写足覆盖解码输出 `[D, D + N)` 的帧。没有输入时不写帧。
    ///
    /// # Errors
    ///
    /// - 指定播放目标时，节目长度或实际入口不满足起播约束。
    /// - 有事件起点不在输入范围内：[`Error::Metadata`]。
    /// - LFE 预检不通过：[`Error::LfeOutOfBand`]。剩余的分析窗在追加尾帧前检查。
    /// - 量化或写帧出错：见 [`LongFrameSpectrum::quantize`] 与 [`write_ajoc_frame`]。
    pub fn finish(self) -> Result<(Vec<Vec<u8>>, AjocRecord<N>)> {
        let mut frames = Vec::new();
        let record = self.finish_into(&mut frames)?;
        Ok((frames, record))
    }

    /// 将尾帧追加到 `frames`，成功时返回整次编码的时间记录。
    /// 若写尾帧失败，已成功追加的帧保留。调用方收集了全部前序帧时，此时的长度就是写帧失败的帧号。
    ///
    /// # Errors
    ///
    /// 同 [`Self::finish`]。事件范围在追加尾帧前校验，出错的对象和采样见 [`Error::Metadata`]。
    pub fn finish_into(mut self, frames: &mut Vec<Vec<u8>>) -> Result<AjocRecord<N>> {
        self.write_tail(frames)?;
        Ok(self.into_record())
    }

    /// 追加尾帧，返回包括不足一块的尾部在内的实际对象分配统计。
    ///
    /// # Errors
    ///
    /// 同 [`Self::finish_into`]。
    pub fn finish_with_routing(
        self,
        frames: &mut Vec<Vec<u8>>,
    ) -> Result<(AjocRecord<N>, Option<RoutingReport>)> {
        let (record, analysis) = self.finish_analyzed(frames)?;
        Ok((record, analysis.routing))
    }

    /// 写入所有排空帧，返回完整节目记录及请求的附加分析。
    ///
    /// # Errors
    ///
    /// 同 [`Self::finish_into`]。
    pub fn finish_analyzed(
        mut self,
        frames: &mut Vec<Vec<u8>>,
    ) -> Result<(AjocRecord<N>, AjocAnalysis)> {
        self.write_tail(frames)?;
        let analysis = AjocAnalysis {
            routing: self.routing_report(),
            quality: self.scorer.as_ref().map(Scorer::result),
        };
        Ok((self.into_record(), analysis))
    }

    /// 校验事件范围和 LFE 尾窗，补零写出剩余的帧。
    fn write_tail(&mut self, frames: &mut Vec<Vec<u8>>) -> Result<()> {
        self.check_events_within(self.input_samples)?;
        if let Some(lfe) = &mut self.lfe {
            lfe.check.finish(&self.mdct)?;
        }
        let needed = if self.input_samples == 0 {
            0
        } else {
            MONO_DELAY.saturating_add(self.input_samples).div_ceil(HOP)
        };
        while self.frames < needed {
            let lfe = self.lfe.as_mut().map(|lfe| &mut lfe.signal);
            for signal in self.objects.iter_mut().chain(lfe) {
                for slot in signal.current.iter_mut().skip(self.filled) {
                    *slot = 0.0;
                }
            }
            frames.push(self.encode_frame()?);
        }
        if let Some(target) = self.playback {
            target.check_timing(self.input_samples, self.iframes.get(1).copied())?;
        }
        Ok(())
    }

    /// 整次编码的记录。
    fn into_record(self) -> AjocRecord<N> {
        AjocRecord {
            first_window_start: MONO_FIRST_WINDOW_START,
            delay: MONO_DELAY,
            frame_origin: FRAME_ORIGIN,
            parameter_window_start: PARAMETER_WINDOW_OFFSET,
            input_samples: self.input_samples,
            frames: self.frames,
            gain_deviations: self.gain_deviations,
            constant_rate: self.constant_rate,
            parameters: self.config.parameters,
            bands: self.bands,
            dry_bits: self.dry_bits,
            wet_bits: self.wet_bits,
            reduced_objects: self.reduced_objects,
            smoothed_bands: self.smoothed_bands,
            dependency: self.config.dependency,
            iframes: self.iframes,
            md_compat: self.md_compat,
        }
    }

    /// 测试用：同 [`Self::finish`]，另给出逐帧选定的 dry 索引。
    #[cfg(test)]
    fn finish_with_dry(mut self) -> Result<(Vec<Vec<u8>>, AjocRecord<N>, CommittedDry<N>)> {
        let mut frames = Vec::new();
        self.write_tail(&mut frames)?;
        let dry = core::mem::take(&mut self.committed_dry);
        Ok((frames, self.into_record(), dry))
    }

    /// 混出当前块的下混，编码核心并估计 dry 矩阵，写成一帧。
    fn encode_frame(&mut self) -> Result<Vec<u8>> {
        let start = i64::try_from(self.frames)
            .ok()
            .and_then(|k| k.checked_mul(2048))
            .expect("帧数远小于 2^52");
        // 先清除静音区间再估计频带占用，防止未进入下混的输入消耗码率或改变其他对象分配。
        // 旧五路固定模式保持 原有码字。
        if N != AJOC_CORE_CHANNELS || self.router.is_some() {
            let last = start.saturating_add((LONG_BLOCK_LINES - 1) as i64);
            for (id, (signal, (_, gain))) in self
                .objects
                .iter_mut()
                .zip(self.schedule.window_properties(start, last))
                .enumerate()
            {
                match gain {
                    Some(crate::ObjectGain::SILENT) => signal.current.fill(0.0),
                    None => {
                        for (i, x) in signal.current.iter_mut().enumerate() {
                            let at = start.saturating_add(i64::try_from(i).expect("块内采样"));
                            if self
                                .schedule
                                .trajectory(id, at)
                                .is_some_and(|(g, _)| g == 0.0)
                            {
                                *x = 0.0;
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        if let Some(router) = &mut self.router {
            router.assign(&self.schedule, &self.objects, start, &self.mdct, self.bands)?;
        }
        for (object, signal) in self.objects.iter().enumerate() {
            for (offset, &value) in signal.current.iter().enumerate() {
                if value == 0.0 {
                    continue;
                }
                let sample = i64::try_from(offset)
                    .ok()
                    .and_then(|offset| start.checked_add(offset))
                    .expect("帧内采样不溢出");
                let mut gains = self
                    .downmix
                    .gains(&self.schedule, object, sample)
                    .expect("对象序号在范围内");
                if let Some(router) = &self.router {
                    router.distribute(object, offset, &mut gains);
                }
                for (channel, gain) in self.core.iter_mut().zip(gains) {
                    *channel.current.get_mut(offset).expect("块长 2048") += gain * value;
                }
            }
        }
        let parameters = self.config.parameters;
        let bands = self.bands;
        let second_slot = match parameters.data_points {
            AjocDataPoints::One => None,
            AjocDataPoints::Two => Some(usize::from(SECOND_POINT_SLOT)),
        };
        let routes = point_routes(
            &self.schedule,
            self.router.as_ref(),
            start.saturating_add(PARAMETER_WINDOW_OFFSET),
            second_slot,
            self.input_samples,
        );
        let mut lines = Vec::with_capacity(N);
        for channel in &self.core {
            let mut spectrum = self.mdct.forward(&channel.block());
            if self.aspx.is_some() {
                // A-SPX 重建交叉子带以上的频段，核心只编码其下的谱线（ADR-0009 第 3 条）。
                for line in spectrum.iter_mut().skip(CROSSOVER_LINE) {
                    *line = 0.0;
                }
            }
            lines.push(spectrum);
        }
        let core = CoreLines {
            scale_factors: lines
                .iter()
                .map(|spectrum| block_scale_factor(spectrum, self.config.scale_factor))
                .collect(),
            lines,
            needs_core_noise: routes
                .iter()
                .flatten()
                .any(|route| matches!(route, ObjectRoute::Shared | ObjectRoute::NotInDownmix)),
            bands,
            quantization: parameters.quantization,
            wet: self.wet.as_ref(),
        };
        let downmix = self.core.each_ref().map(Signal::parameter_window);
        let essences: Vec<_> = self.objects.iter().map(Signal::parameter_window).collect();
        let mut moments = self.estimator.analyze(&downmix, &essences, second_slot);
        // 平滑只改变求解所用的二阶矩，路由判定和核心误差仍按本帧（ADR-0017 第 2 条）。
        let smoothed = self.smoother.as_mut().map_or(0, |smoother| {
            let mut steady = point_steadiness(
                &self.schedule,
                start.saturating_add(PARAMETER_WINDOW_OFFSET),
                second_slot,
                self.input_samples,
            );
            // 上一参数窗起点到当前窗末尾的分配发生变化时，不能沿用原分配的二阶矩。
            let first = start
                .saturating_add(PARAMETER_WINDOW_OFFSET)
                .saturating_sub((PARAMETER_WINDOW + HISTORY) as i64);
            if self.router.as_ref().is_some_and(|r| !r.steady(first)) {
                steady.fill(false);
            }
            smoother.smooth(&mut moments, &steady)
        });
        let oamd = self.schedule.frame(self.frames);
        let limit = self.config.frame_limit_bytes;
        let k = self.frames;
        let dependency = self.config.dependency;
        // DRP 显式对象模式起播需要尽早取得第二个入口。第 1 帧也发起请求，OAMD 需要前值时照常顺延（ADR-0012 第 4 条）。
        let interval = u64::from(dependency.iframe_interval.get());
        let requested = k == 1 || self.entry_pending || k.is_multiple_of(interval);
        let independent = writes_iframe(requested, &oamd);
        let core_oamd = match self.config.downmix {
            AjocDownmix::Static => None,
            AjocDownmix::Dynamic => Some(dynamic_core_oamd(self.layout)?),
        };
        let reuse = dependency.oamd_reuse;
        let links = FrameLinks {
            entry: requested,
            // 每个候选都从上一正式帧之后的前值开始（ADR-0012 第 6 条）。
            previous: (dependency.time_differential
                && !independent
                && !self.previous_dry.is_empty())
            .then_some(AjocPrevious {
                dry: self.previous_dry.as_slice(),
                wet: self.wet.is_some().then_some(self.previous_wet.as_slice()),
                bands: Some(self.previous_bands.as_slice()),
            }),
            core_oamd: core_oamd.as_ref().map_or(OamdCoding::Explicit, |frame| {
                oamd_coding(reuse, independent, self.core_history.as_ref(), frame, k)
            }),
            upmix_oamd: oamd_coding(reuse, independent, self.upmix_history.as_ref(), &oamd, k),
        };
        let envelopes = self
            .aspx
            .as_mut()
            .map(|estimator| estimator.frame(&downmix));
        let (frame, dry) = match (self.config.downmix, self.config.rate) {
            (AjocDownmix::Static, _) => {
                let Candidate { spectra, dry } = core.candidate(0, &moments, &routes)?;
                // 静态核心只接受 ADR-0008 的写法，构造时已排除第二个数据点。
                let frame = write_ajoc_frame(
                    self.counter,
                    AjocDownmix::Static,
                    &spectra,
                    dry.first(),
                    &oamd,
                    limit,
                )?;
                (frame, dry)
            }
            (AjocDownmix::Dynamic, rate) => {
                let lfe = self
                    .lfe
                    .as_ref()
                    .map(|lfe| {
                        lfe_spectrum(&self.mdct, &lfe.signal.block(), self.config.scale_factor)
                    })
                    .transpose()?;
                let silent = &self.silent;
                let md_compat = self.config.md_compat;
                let write =
                    |spectra: &[LongFrameSpectrum; N], dry: &FrameDry<N>, constant: bool| {
                        let core = DynamicCore {
                            spectra,
                            aspx: envelopes.as_ref(),
                            lfe: lfe.as_ref(),
                        };
                        // 每个候选都按上一正式帧判断缺席（ADR-0012 第 6 条）。
                        let absent = absent_objects(parameters, silent, dry);
                        let dry = dry.matrix(bands, parameters, absent.as_deref());
                        if constant {
                            write_unpadded_constant_rate_frame(
                                self.counter,
                                core,
                                dry,
                                &oamd,
                                links,
                                md_compat,
                            )
                        } else {
                            write_linked_dynamic_ajoc_frame(
                                self.counter,
                                core,
                                dry,
                                &oamd,
                                limit,
                                links,
                                md_compat,
                            )
                        }
                    };
                match rate {
                    RateControl::Fixed => {
                        let Candidate { spectra, dry } = core.candidate(0, &moments, &routes)?;
                        (write(&spectra, &dry, false)?, dry)
                    }
                    RateControl::Constant(rate) => {
                        let budget = rate.frame_bytes(self.frames)?;
                        let choice = core.constant_rate(
                            TrialBudget::encoded(budget),
                            self.frames,
                            self.config.allocation,
                            &moments,
                            &routes,
                            |c| write(&c.spectra, &c.dry, true),
                        )?;
                        let fill_bytes = budget.saturating_sub(choice.frame.len());
                        self.constant_rate.push(ConstantRateFrame {
                            scale_factor_offset: choice.offset,
                            refined_channels: choice.refined,
                            fill_bytes,
                        });
                        (pad_constant_rate_frame(choice.frame, budget)?, choice.dry)
                    }
                }
            }
        };
        if let Some(scorer) = &mut self.scorer {
            scorer.score(
                &self.mdct,
                &self.objects,
                self.input_samples,
                TrialFrame {
                    core: &core,
                    schedule: &self.schedule,
                    dry: &dry,
                    envelopes,
                    rate: self.constant_rate.last(),
                },
            )?;
        }
        if independent {
            self.iframes.push(k);
        }
        let absent = absent_objects(parameters, &self.silent, &dry);
        let matrix = dry.matrix(bands, parameters, absent.as_deref());
        let bits = matrix.parameter_bits(links.previous)?;
        self.dry_bits.push(bits.dry);
        self.wet_bits.push(bits.wet);
        let omitted =
            [links.core_oamd, links.upmix_oamd].map(|coding| coding == OamdCoding::Omitted);
        // 选定的帧写出后才更新跨帧状态：解码端的 dry 与 wet 前值、两份 OAMD 的复用参照和入口请求。
        // 伪代码 16 在每个数据点之后更新前值，所以下一帧的前值是本帧最后一个数据点（ADR-0014 第 3 条）。
        // 解码端按各对象写出的带数还原前值，缺席对象没有前值（ADR-0016 第 3、4 条）。
        let written = matrix.object_bands(links.previous)?;
        self.reduced_objects.push(
            written
                .iter()
                .filter(|written| written.is_some_and(|written| written != bands))
                .count(),
        );
        self.smoothed_bands.push(smoothed);
        self.previous_dry = dry
            .last()
            .iter()
            .zip(&written)
            .map(|(row, written)| {
                written.map(|written| {
                    row.map(|values| {
                        regroup_bands(&values, bands, written, FINE_DRY_ZERO)
                            .expect("写帧器只选能改写的带数")
                    })
                })
            })
            .collect();
        self.previous_bands = written
            .iter()
            .map(|written| written.unwrap_or(bands))
            .collect();
        if let Some(rows) = dry.wet.last() {
            self.previous_wet = rows
                .iter()
                .zip(&written)
                .map(|(row, written)| written.map(|_| *row))
                .collect();
        }
        if reuse {
            if let (Some(frame), [false, _]) = (&core_oamd, omitted) {
                self.core_history = Some(OamdHistory::after(frame, k));
            }
            if let [_, false] = omitted {
                self.upmix_history = Some(OamdHistory::after(&oamd, k));
            }
        }
        self.entry_pending = requested && !independent;
        self.silent = dry.silent();
        // 各数据点按自己的半窗路由核对固定锚点的增益（ADR-0014 第 4 条）。
        for (routes, rows) in routes.iter().zip(&dry.points) {
            for (object, (route, row)) in routes.iter().zip(rows).enumerate() {
                if let Some(deviation) = gain_deviation(*route, row, object, self.frames)
                    && !self
                        .gain_deviations
                        .iter()
                        .any(|d| d.object == object && d.gain_db == deviation.gain_db)
                {
                    self.gain_deviations.push(deviation);
                }
            }
        }
        #[cfg(test)]
        self.committed_dry.push(dry);
        let lfe = self.lfe.as_mut().map(|lfe| &mut lfe.signal);
        for signal in self.objects.iter_mut().chain(&mut self.core).chain(lfe) {
            signal.advance();
        }
        self.filled = 0;
        self.counter = self.counter.next();
        self.frames = self.frames.saturating_add(1);
        Ok(frame)
    }
}

/// 测试用：逐帧选定的 dry 索引。
#[cfg(test)]
type CommittedDry<const N: usize = AJOC_CORE_CHANNELS> = Vec<FrameDry<N>>;

/// 一帧的 dry 与 wet 行：每个数据点逐对象一行，按 `ajoc_data()` 中数据点的顺序（ADR-0014 第 2 条，ADR-0015 第 2 条）。
#[derive(Debug, Clone, PartialEq)]
struct FrameDry<const N: usize = AJOC_CORE_CHANNELS> {
    /// 一或两个数据点，各有相同的对象数。
    points: Vec<Vec<AjocDryRow<N>>>,
    /// 写去相关器时与 `points` 一一对应的 wet 行，否则为空。
    wet: Vec<Vec<AjocWetRow>>,
}

impl<const N: usize> FrameDry<N> {
    /// 第一个数据点，从时隙 0 起生效。
    fn first(&self) -> &[AjocDryRow<N>] {
        self.points.first().expect("至少一个数据点")
    }

    /// 最后一个数据点。
    fn last(&self) -> &[AjocDryRow<N>] {
        self.points.last().expect("至少一个数据点")
    }

    /// 各对象在每个数据点的 dry 行和 wet 行是否都全为零。
    fn silent(&self) -> Vec<bool> {
        let mut silent = vec![true; self.first().len()];
        for rows in &self.points {
            for (silent, row) in silent.iter_mut().zip(rows) {
                *silent &= is_silent(row);
            }
        }
        for rows in &self.wet {
            for (silent, row) in silent.iter_mut().zip(rows) {
                *silent &= is_wet_silent(row);
            }
        }
        silent
    }

    /// 按实际带数、稀疏开关、量化方式和去相关器个数组成写帧器所用的 A-JOC 参数。第二个数据点从时隙 16 起生效。
    fn matrix<'a>(
        &'a self,
        bands: AjocBands,
        parameters: AjocParameterCoding,
        absent: Option<&'a [bool]>,
    ) -> AjocDryMatrix<'a, N> {
        AjocDryMatrix {
            rows: self.first(),
            bands,
            sparse: parameters.sparse,
            absent,
            quantization: parameters.quantization,
            second: self.points.get(1).map(|rows| AjocSecondPoint {
                start: SECOND_POINT_SLOT,
                rows,
            }),
            wet: self.wet.first().map(|rows| AjocWetMatrix {
                decorrelators: parameters.decorrelators,
                rows,
                second: self.wet.get(1).map(Vec::as_slice),
            }),
            reduce_bands: parameters.reduce_bands,
        }
    }
}

/// 各数据点所估计的参数窗中，每个对象可单独恢复的核心声道（ADR-0014 第 4 条）。一个数据点时判定整窗；两个数据点时
/// 前后两半各自判定，后一半的 QMF 历史落在前一半内。
fn point_routes<const N: usize>(
    schedule: &ObjectSchedule,
    router: Option<&Router<N>>,
    window_start: i64,
    second_slot: Option<usize>,
    input_samples: u64,
) -> Vec<Vec<ObjectRoute<N>>> {
    let routes = |start, len| {
        routed_objects(
            schedule,
            start,
            len,
            input_samples,
            |o, first, last, mask| {
                if let Some(r) = router {
                    r.include(o, first, last, mask);
                }
            },
        )
    };
    let Some(slot) = second_slot else {
        return vec![routes(window_start, PARAMETER_WINDOW)];
    };
    let split = slot.checked_mul(SLOT_SAMPLES).expect("帧内时隙");
    let later = PARAMETER_WINDOW.checked_sub(split).expect("帧内时隙");
    let second_start = window_start.saturating_add(i64::try_from(split).expect("帧内时隙"));
    vec![routes(window_start, split), routes(second_start, later)]
}

/// 各数据点的二阶矩能否沿用上一段平滑（ADR-0017 第 3 条）：从上一段参数窗的 QMF 历史起点到本段末尾，各对象的位置和
/// 增益都不变。本帧第一段的上一段是上一帧的最后一段。
fn point_steadiness(
    schedule: &ObjectSchedule,
    window_start: i64,
    second_slot: Option<usize>,
    input_samples: u64,
) -> Vec<bool> {
    let samples = |count: usize| i64::try_from(count).expect("帧内采样");
    let window_end = window_start
        .saturating_add(samples(PARAMETER_WINDOW))
        .saturating_sub(1);
    let steady = |previous_start: i64, last: i64| {
        metadata_steady(
            schedule,
            previous_start.saturating_sub(samples(HISTORY)),
            last,
            input_samples,
        )
    };
    let Some(slot) = second_slot else {
        return vec![steady(
            window_start.saturating_sub(samples(PARAMETER_WINDOW)),
            window_end,
        )];
    };
    let split =
        window_start.saturating_add(samples(slot.checked_mul(SLOT_SAMPLES).expect("帧内时隙")));
    vec![
        steady(
            split.saturating_sub(samples(PARAMETER_WINDOW)),
            split.saturating_sub(1),
        ),
        steady(window_start, window_end),
    ]
}

/// 一帧核心的原谱和按原规则选出的比例因子 `sf_c`（ADR-0011 第 3 条）。
struct CoreLines<'a> {
    lines: Vec<[f64; LONG_BLOCK_LINES]>,
    scale_factors: Vec<u8>,
    /// 共享声道时 dry 估计计入核心的量化误差。未进入下混的对象沿用原有的 dry 求解，以保留既有码流。
    needs_core_noise: bool,
    /// 核心误差按与 dry 估计相同的参数带划分（ADR-0012 第 2 条）。
    bands: AjocBands,
    /// dry 与 wet 估计取哪种量化的最近级（ADR-0013 第 2 条）。
    quantization: AjocQuantization,
    /// 写去相关器时的 wet 估计模型（ADR-0015 第 4 条）。
    wet: Option<&'a WetModel>,
}

/// 一组比例因子偏移下的核心谱和 dry 参数。
struct Candidate<const N: usize = AJOC_CORE_CHANNELS> {
    spectra: [LongFrameSpectrum; N],
    dry: FrameDry<N>,
}

/// 恒定码率下选定的未填充帧（ADR-0011 第 3 条，ADR-0019 第 2 条）。
struct ConstantRateChoice<const N: usize = AJOC_CORE_CHANNELS> {
    frame: Vec<u8>,
    dry: FrameDry<N>,
    /// 统一偏移 `Δ_k`。
    offset: u8,
    /// 改用 `Δ_k − 1` 的声道，按布局列序排列。
    refined: [bool; N],
}

/// 试写总长与谱位数的独立约束。只有实际打包 ASF 的写入器能用已写的谱位数作为总长下界。
#[derive(Clone, Copy)]
struct TrialBudget {
    bytes: usize,
    max_spectrum_bits: usize,
}

impl TrialBudget {
    fn encoded(bytes: usize) -> Self {
        Self {
            bytes,
            max_spectrum_bits: bytes.saturating_mul(8),
        }
    }
}

impl CoreLines<'_> {
    /// 各路统一按 `min(255, sf_c + offset)` 量化，见 [`Self::candidate_with_offsets`]。
    fn candidate<const N: usize>(
        &self,
        offset: u8,
        moments: &[FrameMoments<N>],
        routes: &[Vec<ObjectRoute<N>>],
    ) -> Result<Candidate<N>> {
        self.candidate_with_offsets([offset; N], moments, routes)
    }

    /// 第 c 路按 `min(255, sf_c + offsets[c])` 量化并编码，再按这次的量化误差逐数据点求 dry，写去相关器时再按选定的
    /// dry 求 wet。`moments` 与 `routes` 按数据点一一对应；核心误差按整帧估计，各数据点共用（ADR-0014 第 4 条，
    /// ADR-0015 第 4 条）。
    fn candidate_with_offsets<const N: usize>(
        &self,
        offsets: [u8; N],
        moments: &[FrameMoments<N>],
        routes: &[Vec<ObjectRoute<N>>],
    ) -> Result<Candidate<N>> {
        Ok(self
            .candidate_with_limit(offsets, moments, routes, usize::MAX)?
            .expect("无限制时不跳过候选"))
    }

    /// 已有列的实际 ASF 位数是整帧位数的下界。仅据此提前终止，不假设帧长随偏移单调。
    fn candidate_with_limit<const N: usize>(
        &self,
        offsets: [u8; N],
        moments: &[FrameMoments<N>],
        routes: &[Vec<ObjectRoute<N>>],
        limit_bits: usize,
    ) -> Result<Option<Candidate<N>>> {
        let mut spectra = Vec::with_capacity(N);
        let mut payload_bits = 0_usize;
        let mut core_lines = self.needs_core_noise.then(|| Vec::with_capacity(N));
        for ((lines, base), offset) in self.lines.iter().zip(&self.scale_factors).zip(offsets) {
            let scale_factor = base.saturating_add(offset);
            let quantized = quantize_lines(lines, scale_factor)?;
            let spectrum = encode(&quantized, scale_factor)?;
            payload_bits = payload_bits.saturating_add(spectrum.fullband_bits());
            if payload_bits > limit_bits {
                return Ok(None);
            }
            if let Some(core_lines) = &mut core_lines {
                core_lines.push((*lines, reconstruct_lines(&quantized, scale_factor)));
            }
            spectra.push(spectrum);
        }
        let noise = core_lines.as_deref().map_or_else(
            || [[[0.0; N]; N]; crate::frame::AJOC_PARAMETER_BANDS],
            |lines| relative_core_noise(lines, self.bands),
        );
        let points: Vec<Vec<AjocDryRow<N>>> = moments
            .iter()
            .zip(routes)
            .map(|(moments, routes)| moments.solve(routes, &noise, self.quantization))
            .collect();
        let wet = self.wet.map_or_else(Vec::new, |model| {
            moments
                .iter()
                .zip(&points)
                .zip(routes)
                .map(|((moments, dry), routes)| {
                    model.solve(moments, dry, routes, &noise, self.quantization)
                })
                .collect()
        });
        Ok(Some(Candidate {
            spectra: spectra.try_into().expect("核心路数与布局一致"),
            dry: FrameDry { points, wet },
        }))
    }

    /// 细化一步的声道顺序（ADR-0019 第 2 条）。对原谱能量 `E_c` 为正的声道求 `(e_c(Δ) − e_c(Δ − 1)) / E_c`，`e_c(δ)` 是
    /// 按 `min(255, sf_c + δ)` 量化再重建的谱域平方误差。只保留为正的声道，从大到小排列，相等时保持 L、R、C、Ls、Rs
    /// 的顺序。`Δ − 1` 下量化值不可表示的声道跳过。
    fn refinement_order(&self, offset: u8) -> Result<Vec<usize>> {
        let finer = offset.saturating_sub(1);
        let mut ranked = Vec::with_capacity(self.lines.len());
        for (channel, (lines, base)) in self.lines.iter().zip(&self.scale_factors).enumerate() {
            let energy: f64 = lines.iter().map(|x| x * x).sum();
            if energy == 0.0 {
                continue;
            }
            let error = |delta: u8| -> Result<f64> {
                let scale_factor = base.saturating_add(delta);
                let quantized = quantize_lines(lines, scale_factor)?;
                Ok(lines
                    .iter()
                    .zip(reconstruct_lines(&quantized, scale_factor))
                    .map(|(source, decoded)| {
                        let difference = source - decoded;
                        difference * difference
                    })
                    .sum())
            };
            let refined = match error(finer) {
                Err(Error::QuantizedLineOutOfRange { .. }) => continue,
                result => result?,
            };
            let gain = (error(offset)? - refined) / energy;
            if gain > 0.0 {
                ranked.push((channel, gain));
            }
        }
        // 稳定排序：增益相等的声道保持原顺序。
        ranked.sort_by(|a, b| b.1.total_cmp(&a.1));
        Ok(ranked.into_iter().map(|(channel, _)| channel).collect())
    }

    /// 用本帧的填充逐路细化一步（ADR-0019 第 2 条）。`choice` 是统一偏移 `Δ_k > 0` 下放得下 `budget` 的未填充帧；
    /// 按 [`Self::refinement_order`] 逐路在已接受的细化之上改用 `Δ_k − 1`，重算 dry 并实写整帧，不超过 `budget`
    /// 时接受。子流超限或试写时已确定超出预算的试写同样不接受。
    fn refine<const N: usize>(
        &self,
        choice: &mut ConstantRateChoice<N>,
        budget: usize,
        moments: &[FrameMoments<N>],
        routes: &[Vec<ObjectRoute<N>>],
        write: &mut impl FnMut(&Candidate<N>) -> Result<Vec<u8>>,
    ) -> Result<()> {
        let offset = choice.offset;
        let finer = offset.saturating_sub(1);
        for channel in self.refinement_order(offset)? {
            let mut refined = choice.refined;
            *refined.get_mut(channel).expect("核心声道序号") = true;
            let offsets = refined.map(|refined| if refined { finer } else { offset });
            let trial = self
                .candidate_with_offsets(offsets, moments, routes)
                .and_then(|candidate| Ok((write(&candidate)?, candidate.dry)));
            match trial {
                Ok((frame, dry)) if frame.len() <= budget => {
                    *choice = ConstantRateChoice {
                        frame,
                        dry,
                        offset,
                        refined,
                    };
                }
                Ok(_)
                | Err(
                    Error::QuantizedLineOutOfRange { .. } | Error::SubstreamPayloadTooLarge { .. },
                ) => {}
                Err(Error::CapacityExceeded { limit_bits, .. }) if limit_bits / 8 >= budget => {}
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    /// 在 `0..=max_c(255 − sf_c)` 中从零逐一试写，选出未填充帧长不超过 `budget` 的首个候选及其偏移
    /// （ADR-0011 第 2、3 条）。量化值不可表示、子流超限或试写时已确定超出预算的候选跳过。`allocation` 为
    /// [`CoreAllocation::RefineWithFill`]、偏移大于 0 且帧未写满预算时，再用填充逐路细化（ADR-0019 第 2 条）。
    fn constant_rate<const N: usize>(
        &self,
        limit: TrialBudget,
        frame: u64,
        allocation: CoreAllocation,
        moments: &[FrameMoments<N>],
        routes: &[Vec<ObjectRoute<N>>],
        mut write: impl FnMut(&Candidate<N>) -> Result<Vec<u8>>,
    ) -> Result<ConstantRateChoice<N>> {
        let budget = limit.bytes;
        let last = self
            .scale_factors
            .iter()
            .map(|base| u8::MAX.saturating_sub(*base))
            .max()
            .unwrap_or(0);
        let mut required: Option<usize> = None;
        let mut skipped: Option<(u8, Error)> = None;
        let mut deferred = Vec::new();
        let mut offsets = 0..=last;
        loop {
            let (offset, limit) = if let Some(k) = offsets.next() {
                (k, limit.max_spectrum_bits)
            } else if let Some(k) = deferred.pop() {
                // 只在整帧无解时补测，保留既有的最小字节数和首个错误。
                (k, usize::MAX)
            } else {
                break;
            };
            let written = match self.candidate_with_limit([offset; N], moments, routes, limit) {
                Ok(None) => {
                    deferred.push(offset);
                    continue;
                }
                Ok(Some(candidate)) => write(&candidate).map(|bytes| (bytes, candidate.dry)),
                Err(e) => Err(e),
            };
            let mut remember = |error| {
                if skipped.is_none_or(|(k, _)| offset < k) {
                    skipped = Some((offset, error));
                }
            };
            match written {
                Ok((bytes, dry)) if bytes.len() <= budget => {
                    let mut choice = ConstantRateChoice {
                        frame: bytes,
                        dry,
                        offset,
                        refined: [false; N],
                    };
                    if allocation == CoreAllocation::RefineWithFill
                        && offset > 0
                        && choice.frame.len() < budget
                    {
                        self.refine(&mut choice, budget, moments, routes, &mut write)?;
                    }
                    return Ok(choice);
                }
                Ok((bytes, _)) => {
                    required = Some(required.map_or(bytes.len(), |r| r.min(bytes.len())));
                }
                Err(
                    error @ (Error::QuantizedLineOutOfRange { .. }
                    | Error::SubstreamPayloadTooLarge { .. }),
                ) => {
                    remember(error);
                }
                // 写入器可能在统计子流总长前就用满容量。其容量已覆盖预算时，这个候选必然放不下。
                Err(error @ Error::CapacityExceeded { limit_bits, .. })
                    if limit_bits / 8 >= budget =>
                {
                    remember(error);
                }
                Err(error) => return Err(error),
            }
        }
        Err(match (required, skipped) {
            (Some(required_bytes), _) => Error::ConstantRateBudgetExceeded {
                frame,
                budget_bytes: budget,
                required_bytes,
            },
            (None, Some((_, error))) => error,
            (None, None) => unreachable!("偏移区间至少含 0"),
        })
    }
}

/// 本帧 dry 行全为零、上一正式帧也全为零的对象写作缺席（ADR-0012 第 3 条）。两个数据点时，两帧的每个数据点都须
/// 为零（ADR-0014 第 2 条）；写去相关器时 wet 行也须全为零（ADR-0015 第 2 条）。未开启缺席时返回 `None`。
fn absent_objects<const N: usize>(
    parameters: AjocParameterCoding,
    silent: &[bool],
    dry: &FrameDry<N>,
) -> Option<Vec<bool>> {
    parameters.absent_objects.then(|| {
        dry.silent()
            .into_iter()
            .zip(silent)
            .map(|(now, &previous)| previous && now)
            .collect()
    })
}

/// 一份 OAMD 在第 `k` 帧的写法（ADR-0012 第 5 条）。不复用时写出全部块；依赖帧按轨迹和重发间隔判断是否省去全部块；
/// 其余按参照复用。首帧之前没有参照，I 帧首块总写绝对属性。
fn oamd_coding<'a>(
    reuse: bool,
    independent: bool,
    history: Option<&'a OamdHistory>,
    frame: &OamdFrame,
    k: u64,
) -> OamdCoding<'a> {
    if !reuse {
        return OamdCoding::Explicit;
    }
    match history {
        Some(history) if !independent && history.can_omit(frame, k) => OamdCoding::Omitted,
        history => OamdCoding::Reuse {
            previous: history.map(OamdHistory::objects),
        },
    }
}

/// 实际写出的参数带数（ADR-0012 第 2 条）：固定带数照用；自动选带只用于恒定码率，取覆盖编码设置和对象数的已验收
/// 档位，没有这样的档位时取 23 带。
pub(crate) fn written_bands_for(
    config: &AjocConfig,
    objects: usize,
    layout: AjocCoreLayout,
) -> Result<AjocBands> {
    match config.parameters.bands {
        AjocBandSelection::Fixed(bands) => Ok(bands),
        AjocBandSelection::Automatic => {
            let RateControl::Constant(rate) = config.rate else {
                return Err(Error::AutomaticBandsNeedConstantRate);
            };
            ACCEPTED_BANDS
                .iter()
                .find(|tier| layout == AjocCoreLayout::Five && tier.covers(config, rate, objects))
                .map_or(Ok(AjocBands::FULL), |tier| AjocBands::new(tier.bands))
        }
    }
}

/// 一个对象的 dry 行全为细量化零点 50。所写参数带之外的项本来就是 50，所以按整行判断。
fn is_silent<const N: usize>(row: &AjocDryRow<N>) -> bool {
    row.iter().flatten().all(|&q| q == FINE_DRY_ZERO)
}

/// 一个对象的 wet 行全为细量化零点 20。所写去相关器和参数带之外的项本来就是 20，所以按整行判断。
fn is_wet_silent(row: &AjocWetRow) -> bool {
    row.iter().flatten().all(|&q| q == FINE_WET_ZERO)
}

/// 固定锚点在所有正能量带写同一索引。取实际写出的第一项，以 a × D(q) 对照目标呈现电平。
fn gain_deviation<const N: usize>(
    route: ObjectRoute<N>,
    row: &crate::frame::AjocDryRow<N>,
    object: usize,
    first_frame: u64,
) -> Option<AjocGainDeviation> {
    let ObjectRoute::Anchor {
        channel,
        fixed_gain: Some(gain),
    } = route
    else {
        return None;
    };
    let gain_db = gain.db()?;
    let index = row
        .get(channel)?
        .iter()
        .copied()
        .find(|&q| q != FINE_DRY_ZERO)?;
    let predicted_db = 20.0 * libm::log10(gain.linear() * fine_dry_value(index)?);
    (predicted_db.abs() > 0.10).then_some(AjocGainDeviation {
        object,
        gain_db,
        first_frame,
        predicted_db,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ajoc::AJOC_NUM_BANDS;
    use crate::aspx::AspxEnvelope;
    use crate::downmix::pan_5_0;
    use crate::dry_matrix::object_routes;
    use crate::frame::{
        AJOC_PARAMETER_BANDS, AjocSampleInfo, ajoc_sample_info, ajoc_sample_layout,
        write_aspx_ajoc_frame, write_constant_rate_ajoc_frame, write_dynamic_ajoc_frame,
    };
    use crate::oamd::ObjectPosition;
    use crate::rate::ConstantBitRate;
    use crate::scene::{Event, RoomPosition, Timeline};

    mod layouts;
    mod quality;
    mod routing;

    fn written_bands(config: &AjocConfig, objects: usize) -> Result<AjocBands> {
        written_bands_for(config, objects, AjocCoreLayout::Five)
    }

    const CONFIG: AjocConfig = AjocConfig {
        downmix: AjocDownmix::Static,
        aspx: false,
        lfe: false,
        scale_factor: 160,
        frame_limit_bytes: 16_384,
        gain_ramps: GainRamps::Reject,
        rate: RateControl::Fixed,
        allocation: CoreAllocation::Uniform,
        parameters: AjocParameterCoding::DENSE,
        dependency: FrameDependency::NONE,
        md_compat: MdCompat::Minimum,
    };

    fn fixed(position: RoomPosition, gain_db: f64) -> ObjectMetadata {
        ObjectMetadata {
            position: Timeline::fixed(position),
            gain_db: Timeline::fixed(gain_db),
        }
    }

    /// 确定性的测试 PCM：正弦加伪随机噪声，幅度不超过 0.45。
    fn pcm(count: usize, seed: u64, frequency: f64) -> Vec<f32> {
        let mut state = seed;
        (0..count)
            .map(|index| {
                state = state
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407);
                let high = u32::try_from(state.wrapping_shr(40)).expect("高 24 位");
                let noise = f64::from(high) / 16_777_216.0 - 0.5;
                let time = f64::from(u32::try_from(index).expect("不溢出")) / 48_000.0;
                let tone = libm::sin(2.0 * core::f64::consts::PI * frequency * time);
                (0.3 * tone + 0.15 * noise) as f32
            })
            .collect()
    }

    fn encode(
        objects: &[ObjectMetadata],
        inputs: &[Vec<f32>],
        chunk: usize,
    ) -> (Vec<Vec<u8>>, AjocRecord) {
        encode_with(CONFIG, objects, inputs, chunk)
    }

    fn encode_with(
        config: AjocConfig,
        objects: &[ObjectMetadata],
        inputs: &[Vec<f32>],
        chunk: usize,
    ) -> (Vec<Vec<u8>>, AjocRecord) {
        let mut encoder = FiveChannelAjocEncoder::new(config, objects).expect("配置合法");
        let length = inputs.first().map_or(0, Vec::len);
        let mut frames = Vec::new();
        let mut offset = 0;
        while offset < length {
            let end = offset.saturating_add(chunk).min(length);
            let pieces: Vec<&[f32]> = inputs
                .iter()
                .map(|input| input.get(offset..end).expect("片段范围"))
                .collect();
            frames.extend(encoder.push(&pieces).expect("应能编码"));
            offset = end;
        }
        let (tail, record) = encoder.finish().expect("应能编码");
        frames.extend(tail);
        (frames, record)
    }

    /// 从完整输入独立排出的一帧：核心谱、dry 参数和 OAMD。
    type Parts = (
        [LongFrameSpectrum; AJOC_CORE_CHANNELS],
        Vec<AjocDryRow>,
        OamdFrame,
    );

    /// 下混按排块的输入轨迹逐采样求和，核心长块覆盖 `[(k − 1) × 2048, (k + 1) × 2048)`，
    /// 参数窗从 `k × 2048 + window_offset` 起取 2048 个采样。
    fn expected_parts(
        objects: &[ObjectMetadata],
        inputs: &[Vec<f32>],
        window_offset: i64,
    ) -> Vec<Parts> {
        expected_parts_with(objects, inputs, window_offset, false, 0).0
    }

    /// 同 [`expected_parts`]。`aspx` 时核心谱线从 1888 起置零，并另按同一参数窗估计各路的 A-SPX 包络。
    /// 各路比例因子统一加 `offset`（饱和到 255），dry 按该次的量化误差求解（ADR-0011 第 3 条）。
    fn expected_parts_with(
        objects: &[ObjectMetadata],
        inputs: &[Vec<f32>],
        window_offset: i64,
        aspx: bool,
        offset: u8,
    ) -> (Vec<Parts>, Vec<[AspxEnvelope; AJOC_CORE_CHANNELS]>) {
        let expected = expected_frames(objects, inputs, window_offset, aspx, |_, _| offset, PLAIN);
        (expected.parts, expected.envelopes)
    }

    /// [`expected_frames`] 的估计设置：第二个数据点的起始时隙、平滑强度和去相关器个数。
    #[derive(Debug, Clone, Copy)]
    struct Estimation {
        second_slot: Option<usize>,
        smoothing: u8,
        decorrelators: usize,
    }

    /// 每帧一个数据点，不平滑，不写去相关器。
    const PLAIN: Estimation = Estimation {
        second_slot: None,
        smoothing: 0,
        decorrelators: 0,
    };

    /// [`expected_frames`] 的结果。
    struct ExpectedFrames {
        /// 各帧的核心、第一个数据点的行和 OAMD。
        parts: Vec<Parts>,
        /// 各帧的 A-SPX 包络，不估计时为空。
        envelopes: Vec<[AspxEnvelope; AJOC_CORE_CHANNELS]>,
        /// 两个数据点时各帧第二个数据点的行，否则为空。
        second_rows: Vec<Vec<AjocDryRow>>,
        /// 开启平滑时各帧沿用前值的参数带数，否则为空。
        smoothed_bands: Vec<usize>,
        /// 写去相关器时各帧逐数据点的 wet 行，否则为空。
        wet: Vec<Vec<Vec<AjocWetRow>>>,
    }

    impl ExpectedFrames {
        /// 第 `k` 帧各数据点的 dry 行。
        fn rows(&self, k: usize) -> Vec<Vec<AjocDryRow>> {
            let (_, first, _) = self.parts.get(k).expect("帧");
            core::iter::once(first.clone())
                .chain(self.second_rows.get(k).cloned())
                .collect()
        }
    }

    /// 同 [`expected_parts_with`]。`estimation.second_slot` 给出时隙 s 时，参数窗按 `[0, s)` 与 `[s, 32)` 分成两段，
    /// 各段按自己的采样区间判定路由、按同一核心误差求解（ADR-0014 第 4 条）：`parts` 中是第一段的行，第二段的行另行
    /// 返回。
    ///
    /// `estimation.smoothing` 大于 0 时，各段二阶矩先送入同强度的平滑器（ADR-0017 第 2 条），逐帧返回其平滑带数。
    /// 元数据是否平稳由场景的事件直接判定：只接受立即生效的事件，采样 t 的事件落在 `(上一段起点 − 576, 本段末尾]`
    /// 内时该段重置。`estimation.decorrelators` 大于 0 时另累加对象之间的二阶矩，按各段平滑后的二阶矩和该段的 dry 行
    /// 求 wet 行（ADR-0015 第 4 条）。
    ///
    /// 第 k 帧第 c 路的比例因子加 `offsets(k, c)`（饱和到 255），c 依次为 L、R、C、Ls、Rs；核心误差按这些偏移计算
    /// （ADR-0019 第 2 条）。
    fn expected_frames(
        objects: &[ObjectMetadata],
        inputs: &[Vec<f32>],
        window_offset: i64,
        aspx: bool,
        offsets: impl Fn(u64, usize) -> u8,
        estimation: Estimation,
    ) -> ExpectedFrames {
        let Estimation {
            second_slot,
            smoothing,
            decorrelators,
        } = estimation;
        let events: Vec<i64> = objects
            .iter()
            .flat_map(|object| {
                let positions = object.position.events.iter().map(|event| event.duration);
                let gains = object.gain_db.events.iter().map(|event| event.duration);
                assert!(
                    positions.chain(gains).all(|duration| duration == 0),
                    "只接受立即生效的事件"
                );
                object
                    .position
                    .events
                    .iter()
                    .map(|event| event.sample)
                    .chain(object.gain_db.events.iter().map(|event| event.sample))
            })
            .map(|sample| i64::try_from(sample).expect("采样"))
            .collect();
        let shift = |sample: i64, by: i64| sample.checked_add(by).expect("采样坐标不溢出");
        // 参数为上一段的起点和本段的末个采样。一个数据点时每段 2048 个采样，两个数据点时前后两半各 1024 个采样。
        let steady = |previous: i64, last: i64| {
            !events
                .iter()
                .any(|&event| shift(previous, -576) < event && event <= last)
        };
        let mut smoother = (smoothing > 0).then(|| {
            MomentSmoother::new(
                smoothing,
                if second_slot.is_some() { 2 } else { 1 },
                AjocBands::FULL,
            )
        });
        let mut smoothed_bands = Vec::new();
        let length = inputs.first().map_or(0, Vec::len);
        let frames = MONO_DELAY
            .saturating_add(u64::try_from(length).expect("长度"))
            .div_ceil(HOP);
        let schedule =
            ObjectSchedule::with_object_limit(objects, CONFIG.gain_ramps, 15).expect("应能排块");
        let essence = |object: usize, sample: i64| -> f64 {
            usize::try_from(sample)
                .ok()
                .and_then(|index| inputs.get(object)?.get(index))
                .map_or(0.0, |&value| f64::from(value) * ASF_UNITS_PER_FULL_SCALE)
        };
        let downmix = |channel: usize, sample: i64| -> f64 {
            let mut value = 0.0;
            for object in 0..inputs.len() {
                let (gain, position) = schedule.trajectory(object, sample).expect("对象存在");
                let pan = *pan_5_0(position).get(channel).expect("声道");
                let s = essence(object, sample);
                if s != 0.0 {
                    value += pan * gain * s;
                }
            }
            value
        };
        let mdct = LongFrameMdct::new();
        let mut estimator = DryMatrixEstimator::new(inputs.len(), AjocBands::FULL);
        if decorrelators > 0 {
            estimator = estimator.with_object_covariance();
        }
        let wet_model = (decorrelators > 0).then(|| WetModel::new(decorrelators, AjocBands::FULL));
        let mut wet = Vec::new();
        let mut envelopes = AspxEnvelopeEstimator::new();
        let mut aspx_frames = Vec::new();
        let mut second_rows = Vec::new();
        let parts = (0..frames)
            .map(|k| {
                // 输入采样 base + n，越界时 expect 报错。
                let at = |base: i64, n: usize| {
                    i64::try_from(n)
                        .ok()
                        .and_then(|n| base.checked_add(n))
                        .expect("采样坐标不溢出")
                };
                let start = i64::try_from(k)
                    .ok()
                    .and_then(|k| k.checked_mul(2048))
                    .expect("帧号");
                let block_start = start.checked_sub(2048).expect("不溢出");
                let mut core_lines = Vec::with_capacity(AJOC_CORE_CHANNELS);
                let spectra = core::array::from_fn(|channel| {
                    let block: [f64; LONG_BLOCK_WINDOW] =
                        core::array::from_fn(|n| downmix(channel, at(block_start, n)));
                    let mut lines = mdct.forward(&block);
                    if aspx {
                        lines.iter_mut().skip(1888).for_each(|line| *line = 0.0);
                    }
                    let scale_factor = block_scale_factor(&lines, CONFIG.scale_factor)
                        .saturating_add(offsets(k, channel));
                    let q = quantize_lines(&lines, scale_factor).expect("应能量化");
                    core_lines.push((lines, reconstruct_lines(&q, scale_factor)));
                    LongFrameSpectrum::quantize(&lines, scale_factor).expect("应能量化")
                });
                let window_start = start.checked_add(window_offset).expect("不溢出");
                let windows = core::array::from_fn(|channel| {
                    Box::new(core::array::from_fn(|n| {
                        downmix(channel, at(window_start, n))
                    }))
                });
                let essences: Vec<_> = (0..inputs.len())
                    .map(|object| {
                        Box::new(core::array::from_fn(|n| {
                            essence(object, at(window_start, n))
                        }))
                    })
                    .collect();
                if aspx {
                    aspx_frames.push(envelopes.frame(&windows));
                }
                let noise = relative_core_noise(&core_lines, AjocBands::FULL);
                let routes = |start: i64, samples: usize| {
                    object_routes(&schedule, start, samples, length as u64)
                };
                // 各段的起点、采样数和上一段的起点。两个数据点时前一半的上一段是前一帧的后一半。
                let segments: Vec<(i64, usize, i64)> = match second_slot {
                    None => vec![(window_start, PARAMETER_WINDOW, shift(window_start, -2048))],
                    Some(slot) => {
                        let split = slot.checked_mul(64).expect("帧内时隙");
                        let later = shift(window_start, i64::try_from(split).expect("帧内"));
                        let rest = PARAMETER_WINDOW.checked_sub(split).expect("帧内");
                        vec![
                            (window_start, split, shift(later, -2048)),
                            (later, rest, window_start),
                        ]
                    }
                };
                let rows = if second_slot.is_none() && smoother.is_none() && wet_model.is_none() {
                    estimator.frame(
                        &windows,
                        &essences,
                        &routes(window_start, PARAMETER_WINDOW),
                        &noise,
                    )
                } else {
                    let mut moments = estimator.analyze(&windows, &essences, second_slot);
                    if let Some(smoother) = &mut smoother {
                        let steadiness: Vec<bool> = segments
                            .iter()
                            .map(|&(start, samples, previous)| {
                                let samples = i64::try_from(samples).expect("帧内");
                                steady(
                                    previous,
                                    shift(start, samples.checked_sub(1).expect("非空")),
                                )
                            })
                            .collect();
                        smoothed_bands.push(smoother.smooth(&mut moments, &steadiness));
                    }
                    let mut points = Vec::with_capacity(segments.len());
                    let mut wet_points = Vec::with_capacity(segments.len());
                    for (moments, &(start, samples, _)) in moments.iter().zip(&segments) {
                        let routes = routes(start, samples);
                        let dry = moments.solve(&routes, &noise, AjocQuantization::Fine);
                        if let Some(model) = &wet_model {
                            wet_points.push(model.solve(
                                moments,
                                &dry,
                                &routes,
                                &noise,
                                AjocQuantization::Fine,
                            ));
                        }
                        points.push(dry);
                    }
                    if wet_model.is_some() {
                        wet.push(wet_points);
                    }
                    let mut points = points.into_iter();
                    let first = points.next().expect("至少一段");
                    second_rows.extend(points);
                    first
                };
                (spectra, rows, schedule.frame(k))
            })
            .collect();
        ExpectedFrames {
            parts,
            envelopes: aspx_frames,
            second_rows,
            smoothed_bands,
            wet,
        }
    }

    fn write_parts(parts: &[Parts]) -> Vec<Vec<u8>> {
        write_parts_with(parts, AjocDownmix::Static)
    }

    fn write_parts_with(parts: &[Parts], downmix: AjocDownmix) -> Vec<Vec<u8>> {
        let mut counter = SequenceCounter::FIRST;
        parts
            .iter()
            .map(|(spectra, dry, oamd)| {
                let frame = write_ajoc_frame(
                    counter,
                    downmix,
                    spectra,
                    dry,
                    oamd,
                    CONFIG.frame_limit_bytes,
                )
                .expect("应能写帧");
                counter = counter.next();
                frame
            })
            .collect()
    }

    const LEFT_FRONT: RoomPosition = RoomPosition {
        x: -1.0,
        y: 1.0,
        z: 0.0,
    };

    /// 输入坐标 (15/31, −7/31, 0)，即 AC-4 房间坐标的码值 (46, 38, 0)。
    const RIGHT_REAR: RoomPosition = RoomPosition {
        x: 15.0 / 31.0,
        y: -7.0 / 31.0,
        z: 0.0,
    };

    /// 编码器的每帧都等于从完整输入独立排出的结果，与送入的分块无关；参数窗前后各移一个采样或一个时隙时结果不同。
    /// 第三个对象是独占 C 的探针，只在 1311 和 5406 各有一个脉冲。第 k 帧最后看到的采样是 1310 + 2048k（见下一个测试），
    /// 参数窗后移时第 0 帧开始看到 1311，前移时第 2 帧看不到 5406，这两帧的探针行随之在全 50 与非零之间切换。
    #[test]
    fn frames_follow_the_core_blocks_and_parameter_windows() {
        let centre = RoomPosition {
            x: 0.0,
            ..LEFT_FRONT
        };
        let objects = [
            fixed(LEFT_FRONT, 0.0),
            fixed(RIGHT_REAR, -6.0),
            fixed(centre, 0.0),
        ];
        let length = 6000;
        let mut probe = vec![0.0; length];
        for index in [1311, 5406] {
            *probe.get_mut(index).expect("采样") = 0.5;
        }
        let inputs = [pcm(length, 1, 997.0), pcm(length, 2, 4500.0), probe];
        let (frames, record) = encode(&objects, &inputs, 777);
        assert_eq!(frames.len(), 5); // ceil((3392 + 6000) / 2048)
        let parts = [0, -64, -1, 1, 64].map(|shift: i64| {
            let offset = PARAMETER_WINDOW_OFFSET.checked_add(shift).expect("不溢出");
            (shift, expected_parts(&objects, &inputs, offset))
        });
        let [(_, base), (_, _), (_, earlier), (_, later), (_, _)] = &parts;
        // 逐帧 dry 位数按独立排出的各帧参数计。
        let dry_bits = base
            .iter()
            .map(|(_, dry, _)| {
                AjocDryMatrix::dense(dry)
                    .dry_bits(None)
                    .expect("细量化索引")
            })
            .collect();
        assert_eq!(
            record,
            AjocRecord {
                first_window_start: -2048,
                delay: 3392,
                frame_origin: -2048,
                parameter_window_start: -736,
                input_samples: 6000,
                frames: 5,
                gain_deviations: Vec::new(),
                constant_rate: Vec::new(),
                parameters: AjocParameterCoding::DENSE,
                bands: AjocBands::FULL,
                dry_bits,
                wet_bits: vec![0; 5],
                reduced_objects: vec![0; 5],
                smoothed_bands: vec![0; 5],
                dependency: FrameDependency::NONE,
                iframes: vec![0, 1, 2, 3, 4],
                md_compat: 1,
            }
        );
        let probe_row = |parts: &[Parts], frame: usize| -> AjocDryRow {
            let (_, dry, _) = parts.get(frame).expect("帧");
            *dry.get(2).expect("探针对象")
        };
        let silent = [[FINE_DRY_ZERO; AJOC_PARAMETER_BANDS]; AJOC_CORE_CHANNELS];
        assert_eq!(probe_row(base, 0), silent);
        assert_ne!(probe_row(later, 0), silent);
        assert_ne!(probe_row(base, 2), silent);
        assert_eq!(probe_row(earlier, 2), silent);
        assert_eq!(frames, write_parts(base));
        for (shift, shifted) in parts.iter().skip(1) {
            assert_ne!(frames, write_parts(shifted), "参数窗移动 {shift} 个采样");
        }
        let (whole, _) = encode(&objects, &inputs, length);
        assert_eq!(whole, frames);
    }

    /// 动态核心与静态核心写同一组核心谱、dry 索引和上混 OAMD，只换核心写法（ADR-0009 第 2 条的验收）。
    /// 两路对象之一含增益跳变，覆盖上混 OAMD 的多块帧。
    #[test]
    fn the_dynamic_core_keeps_the_static_spectra_and_dry_indices() {
        let objects = [
            fixed(LEFT_FRONT, 0.0),
            ObjectMetadata {
                position: Timeline::fixed(RIGHT_REAR),
                gain_db: Timeline {
                    initial: -6.0,
                    events: vec![Event {
                        sample: 3000,
                        duration: 0,
                        target: 0.0,
                    }],
                },
            },
        ];
        let length = 5000;
        let inputs = [pcm(length, 3, 997.0), pcm(length, 4, 4500.0)];
        let dynamic = AjocConfig {
            downmix: AjocDownmix::Dynamic,
            ..CONFIG
        };
        let (frames, record) = encode_with(dynamic, &objects, &inputs, 1000);
        let (static_frames, static_record) = encode(&objects, &inputs, 1000);
        assert_eq!(record, static_record);
        let parts = expected_parts(&objects, &inputs, PARAMETER_WINDOW_OFFSET);
        assert_eq!(static_frames, write_parts(&parts));
        assert_eq!(frames, write_parts_with(&parts, AjocDownmix::Dynamic));
        assert!(frames.iter().zip(&static_frames).all(|(a, b)| a != b));
    }

    /// A-SPX 核心：每帧等于用置零后的核心谱、同一参数窗估计的包络和 A-JOC 的 dry 参数写出的帧。核心只在
    /// 交叉子带以上与 SIMPLE 不同，所以 dry 索引、OAMD 和时间记录不变。静态核心不接受 A-SPX。
    #[test]
    fn the_aspx_core_codes_the_band_above_the_crossover_separately() {
        let objects = [fixed(LEFT_FRONT, 0.0), fixed(RIGHT_REAR, -6.0)];
        let length = 5000;
        let inputs = [pcm(length, 5, 997.0), pcm(length, 6, 21_000.0)];
        let aspx = AjocConfig {
            downmix: AjocDownmix::Dynamic,
            aspx: true,
            ..CONFIG
        };
        let (frames, record) = encode_with(aspx, &objects, &inputs, 1000);
        let (_, simple_record) = encode(&objects, &inputs, 1000);
        assert_eq!(record, simple_record);
        let (parts, envelopes) =
            expected_parts_with(&objects, &inputs, PARAMETER_WINDOW_OFFSET, true, 0);
        let mut counter = SequenceCounter::FIRST;
        for ((frame, (spectra, dry, oamd)), aspx) in frames.iter().zip(&parts).zip(&envelopes) {
            let expected =
                write_aspx_ajoc_frame(counter, spectra, aspx, dry, oamd, CONFIG.frame_limit_bytes)
                    .expect("应能写帧");
            assert_eq!(frame, &expected);
            counter = counter.next();
        }
        assert_eq!(frames.len(), parts.len());
        // 含 21 kHz 噪声的对象使各帧的 A-SPX 频段非零；静音的首帧取最低级。
        assert!(
            envelopes
                .iter()
                .skip(1)
                .any(|frame| frame.iter().any(|e| e.signal() > 0))
        );
        assert_eq!(
            FiveChannelAjocEncoder::new(
                AjocConfig {
                    aspx: true,
                    ..CONFIG
                },
                &objects
            )
            .map(|_| ()),
            Err(Error::AspxNeedsDynamicCore)
        );
    }

    /// 首帧的参数窗止于输入采样 1312。时隙内最新的采样乘以 `QWIN[0] = 0`（表 D.3），下一时隙才进入分析，
    /// 所以第 0 帧最后看到的是采样 1310：在 1310 发声时 L 列出现单位系数的最近级 60，在 1311 或 1312 时全为 50。
    #[test]
    fn the_first_parameter_window_ends_at_sample_1312() {
        let objects = [fixed(LEFT_FRONT, 0.0)];
        let first_frame = |impulse: usize| {
            let mut input = vec![0.0_f32; 4096];
            *input.get_mut(impulse).expect("采样") = 0.5;
            let (frames, _) = encode(&objects, core::slice::from_ref(&input), 4096);
            let parts = expected_parts(&objects, &[input], PARAMETER_WINDOW_OFFSET);
            assert_eq!(frames, write_parts(&parts));
            parts.into_iter().next().expect("首帧").1
        };
        for late in [1311, 1312] {
            assert_eq!(
                first_frame(late),
                vec![[[50; AJOC_PARAMETER_BANDS]; AJOC_CORE_CHANNELS]],
                "采样 {late}"
            );
        }
        let early = first_frame(1310);
        let [row] = early.as_slice() else {
            panic!("一个对象")
        };
        let [left, rest @ ..] = row;
        assert!(left.contains(&60), "{left:?}");
        assert!(rest.iter().flatten().all(|&q| q == 50), "{rest:?}");
    }

    #[test]
    fn fixed_anchor_reports_only_audible_out_of_tolerance_gains_once() {
        let right = RoomPosition {
            x: 1.0,
            ..LEFT_FRONT
        };
        let tone = pcm(7000, 7, 4500.0);
        let silent = vec![0.0; tone.len()];
        let inputs = [tone.clone(), tone.clone()];
        let (_, record) = encode(
            &[fixed(LEFT_FRONT, 12.0), fixed(right, -20.0)],
            &inputs,
            513,
        );
        assert_eq!(record.gain_deviations.len(), 2);
        for (deviation, (object, gain, predicted)) in record
            .gain_deviations
            .iter()
            .zip([(0, 12, 1.550903), (1, -20, -6.012122)])
        {
            assert_eq!(
                (deviation.object, deviation.gain_db, deviation.first_frame),
                (object, gain, 0)
            );
            assert!((deviation.predicted_db - predicted).abs() < 1e-6);
        }
        let (_, record) = encode(
            &[fixed(LEFT_FRONT, 6.0), fixed(right, 12.0)],
            &[tone, silent],
            2048,
        );
        assert!(record.gain_deviations.is_empty());
    }

    #[test]
    fn configurations_and_inputs_are_checked() {
        let one = [fixed(LEFT_FRONT, 0.0)];
        let r_steps = AjocConfig {
            gain_ramps: GainRamps::RSteps,
            ..CONFIG
        };
        assert_eq!(
            FiveChannelAjocEncoder::new(r_steps, &one).map(|_| ()),
            Err(Error::GainRampsUnsupported)
        );
        let sixteen: Vec<_> = (0..16).map(|_| fixed(LEFT_FRONT, 0.0)).collect();
        assert_eq!(
            FiveChannelAjocEncoder::new(CONFIG, &sixteen).map(|_| ()),
            Err(Error::UnsupportedObjectCount {
                objects: 16,
                max: 15
            })
        );
        assert!(FiveChannelAjocEncoder::new(CONFIG, sixteen.get(..15).expect("15 个")).is_ok());
        let mut encoder = FiveChannelAjocEncoder::new(CONFIG, &one).expect("配置合法");
        assert_eq!(encoder.objects(), 1);
        assert_eq!(
            encoder.push(&[&[0.0; 4], &[0.0; 4]]),
            Err(Error::ObjectInputMismatch {
                objects: 1,
                slices: 2
            })
        );
        assert_eq!(
            encoder.push(&[&[0.0, f32::INFINITY]]),
            Err(Error::NonFiniteObjectSample {
                object: 0,
                sample: 1
            })
        );
        let encoder = FiveChannelAjocEncoder::new(CONFIG, &one).expect("配置合法");
        let (frames, record) = encoder.finish().expect("空输入");
        assert!(frames.is_empty());
        assert_eq!(record.frames, 0);
    }

    /// 渐变按 `R + 1` 写入 OAMD，静态下混跟随同一条轨迹。事件晚于输入时在结束时报告。
    #[test]
    fn gain_ramps_and_late_events() {
        let config = AjocConfig {
            gain_ramps: GainRamps::RPlusOneSteps,
            ..CONFIG
        };
        let ramping = ObjectMetadata {
            position: Timeline::fixed(LEFT_FRONT),
            gain_db: Timeline {
                initial: -6.0,
                events: vec![Event {
                    sample: 63,
                    duration: 32,
                    target: 0.0,
                }],
            },
        };
        let input = pcm(3000, 3, 440.0);
        let mut encoder =
            FiveChannelAjocEncoder::new(config, core::slice::from_ref(&ramping)).expect("配置合法");
        let mut frames = encoder.push(&[&input]).expect("应能编码");
        frames.extend(encoder.finish().expect("应能编码").0);
        let schedule = ObjectSchedule::with_object_limit(&[ramping], GainRamps::RPlusOneSteps, 15)
            .expect("排块");
        assert_eq!(schedule.frame(1).blocks().len(), 2);
        assert_eq!(frames.len(), 4);

        let late = ObjectMetadata {
            position: Timeline::fixed(LEFT_FRONT),
            gain_db: Timeline {
                initial: 0.0,
                events: vec![Event {
                    sample: 3000,
                    duration: 0,
                    target: -6.0,
                }],
            },
        };
        let mut encoder = FiveChannelAjocEncoder::new(CONFIG, &[late]).expect("配置合法");
        encoder.push(&[&input]).expect("应能编码");
        assert!(matches!(
            encoder.finish(),
            Err(Error::Metadata {
                object: 0,
                sample: 3000,
                ..
            })
        ));
    }

    #[test]
    fn the_rear_test_position_is_on_the_grid() {
        let schedule =
            ObjectSchedule::with_object_limit(&[fixed(RIGHT_REAR, 0.0)], GainRamps::Reject, 15)
                .expect("排块");
        let (_, position) = schedule.trajectory(0, 0).expect("对象存在");
        assert_eq!(position, ObjectPosition::new(46, 38, 0).expect("网格"));
    }

    /// ADR-0010 第 1 条：LFE 只用于动态核心；开启后对象片段之后须再接一段 LFE。
    #[test]
    fn lfe_inputs_are_checked() {
        let objects = [fixed(LEFT_FRONT, 0.0)];
        let lfe = AjocConfig {
            lfe: true,
            ..CONFIG
        };
        assert_eq!(
            FiveChannelAjocEncoder::new(lfe, &objects).map(|_| ()),
            Err(Error::LfeNeedsDynamicCore)
        );
        let dynamic = AjocConfig {
            downmix: AjocDownmix::Dynamic,
            ..lfe
        };
        let mut encoder = FiveChannelAjocEncoder::new(dynamic, &objects).expect("配置合法");
        let ten = [0.0_f32; 10];
        assert_eq!(
            encoder.push(&[&ten]),
            Err(Error::LfeInputMismatch {
                objects: 1,
                slices: 1
            })
        );
        let mut bad = [0.0_f32; 10];
        *bad.get_mut(3).expect("序号") = f32::INFINITY;
        assert_eq!(
            encoder.push(&[&ten, &bad]),
            Err(Error::NonFiniteLfeSample { sample: 3 })
        );
        // 997 Hz 的 LFE 在第 0 帧的预检中被拒绝（ADR-0005 第 4 条）。
        let mut encoder = FiveChannelAjocEncoder::new(dynamic, &objects).expect("配置合法");
        let tone: Vec<f32> = (0..4096)
            .map(|n| {
                let time = f64::from(u32::try_from(n).expect("不溢出")) / 48_000.0;
                (0.5 * libm::sin(core::f64::consts::TAU * 997.0 * time)) as f32
            })
            .collect();
        let silence = vec![0.0_f32; tone.len()];
        assert!(matches!(
            encoder.push(&[&silence, &tone]),
            Err(Error::LfeOutOfBand { frame: 0, .. })
        ));
    }

    /// 把 raw 帧 TOC 中 10 位的 `sequence_counter` 改为 `counter`（`TS103190-2:v1.3.1:6.2.1.1`），其余字节不变。
    fn with_counter(raw: &[u8], counter: u16) -> Vec<u8> {
        let mut frame = raw.to_vec();
        let [high, low, ..] = frame.as_mut_slice() else {
            panic!("TOC 至少两字节");
        };
        let [upper, lower] = (counter << 4).to_be_bytes();
        *high = (*high & 0xC0) | (upper & 0x3F);
        *low = (*low & 0x0F) | (lower & 0xF0);
        frame
    }

    /// 同一记录的 DRP 预卷：把末尾的静音 I 帧复制两份放在节目之前，依次重编序号，再写同步帧。
    fn with_preroll(frames: &[Vec<u8>]) -> Vec<u8> {
        let last = frames.last().expect("至少一帧");
        let mut sync = Vec::new();
        for (counter, raw) in [last, last].into_iter().chain(frames).enumerate() {
            let counter = u16::try_from(counter).expect("短流");
            sync.extend(crate::write_sync_frame(&with_counter(raw, counter)).expect("同步帧"));
        }
        sync
    }

    fn sync_stream(frames: &[Vec<u8>]) -> Vec<u8> {
        let mut sync = Vec::new();
        for frame in frames {
            sync.extend(crate::write_sync_frame(frame).expect("同步帧"));
        }
        sync
    }

    /// tools/check_ajoc_levels.py 写出的 48000 个 PCM16 正弦采样 `rint(peak × sin(2π × hz × n/48000 + φ))`，
    /// 初相 φ 以度给出。先量化为 PCM16，再按 WAV 的读法除以 32768。
    fn pcm16_sine(hz: f64, peak: f64, degrees: f64) -> Vec<f32> {
        (0..48_000_u32)
            .map(|n| {
                let phase = 2.0 * core::f64::consts::PI * hz * (f64::from(n) / 48_000.0);
                let sample = libm::rint(peak * libm::sin(phase + degrees.to_radians())) as i16;
                f32::from(sample) / 32_768.0
            })
            .collect()
    }

    #[test]
    fn pcm16_sine_matches_wav_at_zero_crossings() {
        // 48 kHz 采样率下，12 kHz 锚点的偶数采样均为 PCM16 零，读回时是 +0.0。
        for sample in pcm16_sine(12_000.0, 4096.0, 0.0).iter().step_by(2) {
            assert_eq!(sample.to_bits(), 0.0_f32.to_bits());
        }
    }

    /// check_ajoc_levels.py 的五锚点：幅度 4096 的五个正弦依次位于 L、R、C、Ls、Rs，增益均为 0 dB。
    fn anchors() -> (Vec<ObjectMetadata>, Vec<Vec<f32>>) {
        [
            ((-1.0, 1.0), 750.0),
            ((1.0, 1.0), 2250.0),
            ((0.0, 1.0), 4500.0),
            ((-1.0, 0.0), 7500.0),
            ((1.0, 0.0), 12_000.0),
        ]
        .into_iter()
        .map(|((x, y), hz)| {
            (
                fixed(RoomPosition { x, y, z: 0.0 }, 0.0),
                pcm16_sine(hz, 4096.0, 0.0),
            )
        })
        .unzip()
    }

    /// 独立 LFE 验收记录中的 float32 LFE：`10^(−10/20) × sin(2π × 60 × n/48000)`，共 48000 个采样。
    fn lfe_60_hz() -> Vec<f32> {
        let amplitude = libm::pow(10.0, -10.0 / 20.0);
        (0..48_000_u32)
            .map(|n| {
                let time = f64::from(n) / 48_000.0;
                (amplitude * libm::sin(2.0 * core::f64::consts::PI * 60.0 * time)) as f32
            })
            .collect()
    }

    /// 以动态五点核心、上限 160 编码，`lfe` 时最后一路输入是 LFE。
    fn dynamic_frames(
        aspx: bool,
        lfe: bool,
        objects: &[ObjectMetadata],
        inputs: &[Vec<f32>],
    ) -> Vec<Vec<u8>> {
        let config = AjocConfig {
            downmix: AjocDownmix::Dynamic,
            aspx,
            lfe,
            ..CONFIG
        };
        encode_with(config, objects, inputs, 8192).0
    }

    /// `独立 LFE 对照记录（8226468）` 的五锚点：tools/check_ajoc_levels.py 的五个 PCM16 正弦，
    /// 加入 −10 dBFS、60 Hz 的 float32 LFE，比例因子上限 160。无 LFE 的两条同步帧分别等于动态下混和 A-SPX 的编码器输出；
    /// 有 LFE 的两条由测试外程序把声道式 5.1 编码器的 LFE 谱位串插入前者得到。
    #[test]
    fn five_anchor_lfe_streams_match_the_registered_hashes() {
        use sha2::{Digest, Sha256};

        let (objects, mut inputs) = anchors();
        // 返回同步帧和两帧预卷后的同步帧各自的 SHA-256。
        let stream = |aspx: bool, with_lfe: bool, inputs: &[Vec<f32>]| {
            let frames = dynamic_frames(aspx, with_lfe, &objects, inputs);
            let hash = |bytes: &[u8]| format!("{:x}", Sha256::digest(bytes));
            (hash(&sync_stream(&frames)), hash(&with_preroll(&frames)))
        };
        let pair = |sync: &str, preroll: &str| (sync.to_owned(), preroll.to_owned());
        assert_eq!(
            stream(false, false, &inputs),
            pair(
                "1de0e44005cdd014d403b33da0b8984a7f42013ef0e9aa34380396c1f47e4be5",
                "0600928aa85665dfff85c605baff39040501b23951be4c9a752081c0cf271c3f"
            )
        );
        assert_eq!(
            stream(true, false, &inputs),
            pair(
                "d689b9dd0def42835cc023f0a747c0c272891524857055acfa1265fee54106fa",
                "5902e3dbac2886d64d288e599b6fe91f3824d91815140fef1107cf3c3f008b41"
            )
        );
        inputs.push(lfe_60_hz());
        assert_eq!(
            stream(false, true, &inputs),
            pair(
                "22d6cb797050cf83502fe8346e10b263e854863d930b673a59f09fbc1e1ffb77",
                "2e7417da9ee4f95abd48fec6d8809484d35b073082abb1d52baa6b5560ea0bd4"
            )
        );
        assert_eq!(
            stream(true, true, &inputs),
            pair(
                "37c03fa8affac0ad6de19d39d315b5971e2749fb3e96a73f0675389d64d24383",
                "0df39ae7758941be8e30e7ef5c103e13fb430e4774174e3cb568170cd81def81"
            )
        );
    }

    /// 依次核对 SIMPLE 与 A-SPX 的同步流 SHA-256，每种核心先编码 `inputs`，再加入 [`lfe_60_hz`]。
    fn assert_lfe_scene_hashes(
        objects: &[ObjectMetadata],
        inputs: &[Vec<f32>],
        expected: [[&str; 2]; 2],
    ) {
        use sha2::{Digest, Sha256};

        let with_lfe: Vec<Vec<f32>> = inputs.iter().cloned().chain([lfe_60_hz()]).collect();
        for (aspx, hashes) in [false, true].into_iter().zip(expected) {
            for (lfe, sha256) in [false, true].into_iter().zip(hashes) {
                let inputs = if lfe { with_lfe.as_slice() } else { inputs };
                let hash = Sha256::digest(sync_stream(&dynamic_frames(aspx, lfe, objects, inputs)));
                assert_eq!(format!("{hash:x}"), sha256, "A-SPX {aspx}，LFE {lfe}");
            }
        }
    }

    /// `独立 LFE 编码记录（f2bc20f）` 的 panned-45-pair，即 tools/check_ajoc_levels.py 中 `panned-45` 的双对象输入：
    /// 前墙 x = 8/31 − 1 处幅度 80、初相 45° 的弱对象，右前幅度 16000 的强对象，均为 16687.5 Hz。
    /// 本测试和下一个测试的 8 条同步流在 macOS arm64 写出，经 DRP、ICLForge 实解。
    /// SIMPLE 无 LFE 的一条也等于动态下混记录的动态核心输出。
    #[test]
    fn panned_pair_lfe_streams_match_the_registered_hashes() {
        let weak = RoomPosition {
            x: 8.0 / 31.0 - 1.0,
            ..LEFT_FRONT
        };
        let loud = RoomPosition {
            x: 1.0,
            ..LEFT_FRONT
        };
        assert_lfe_scene_hashes(
            &[fixed(weak, 0.0), fixed(loud, 0.0)],
            &[
                pcm16_sine(16_687.5, 80.0, 45.0),
                pcm16_sine(16_687.5, 16_000.0, 0.0),
            ],
            [
                [
                    "e6063d31d42b4996dba28d688c60248c969aeb4a64249ebbb0ac53e640bc96d1",
                    "9e0d9d2864b5624a55825a555e3bd3925321b61f699853b4006f34b889533027",
                ],
                [
                    "37991dc6428f63243ad9a220cf9e422b432447cffcafadf8f4710808f60a6e69",
                    "f9357212a614795b2b927704dcd226dac2f65c0893a780dadfe6e91f37562be6",
                ],
            ],
        );
    }

    /// 同一记录的 event15：五锚点输入依次重复三次，对象 0 在采样 2081 跳至右前、8193 跳回左前，增益均为 0 dB。
    /// SIMPLE 无 LFE 的一条也等于动态下混记录的动态核心输出。
    #[test]
    fn event15_lfe_streams_match_the_registered_hashes() {
        let (anchor_objects, anchor_inputs) = anchors();
        let mut objects: Vec<_> = anchor_objects.iter().cycle().take(15).cloned().collect();
        let jump = |sample, x| Event {
            sample,
            duration: 0,
            target: RoomPosition { x, ..LEFT_FRONT },
        };
        objects.first_mut().expect("15 个对象").position.events =
            vec![jump(2081, 1.0), jump(8193, -1.0)];
        let inputs: Vec<_> = anchor_inputs.iter().cycle().take(15).cloned().collect();
        assert_lfe_scene_hashes(
            &objects,
            &inputs,
            [
                [
                    "a28a0e82ce3553c2f2138ea23f4968676ed90626f7c8261094a18666c68d4f5e",
                    "f9cd0d97491ba63ec8e48781b548a2249708e8f4a623ed3cbd08c0c8e06e6626",
                ],
                [
                    "6171e150cb140cf0effb1aea2fb781f1cc0450386aaa1c3ba5f11820b4fa13d3",
                    "50733f7e1be26989879124066a17e135aa10802debb7f7638dc27ab15e07d150",
                ],
            ],
        );
    }

    /// 恒定码率只用于动态核心，最大计划帧长不得超过帧长上限（ADR-0011 第 1、2 条）。
    #[test]
    fn constant_rate_needs_the_dynamic_core_within_the_frame_limit() {
        let rate = RateControl::Constant(ConstantBitRate::new(768_000).expect("码率合法"));
        let objects = [fixed(LEFT_FRONT, 0.0)];
        let static_core = AjocConfig { rate, ..CONFIG };
        assert_eq!(
            FiveChannelAjocEncoder::new(static_core, &objects).err(),
            Some(Error::ConstantRateNeedsDynamicCore)
        );
        let tight = AjocConfig {
            downmix: AjocDownmix::Dynamic,
            frame_limit_bytes: 4095,
            rate,
            ..CONFIG
        };
        assert_eq!(
            FiveChannelAjocEncoder::new(tight, &objects).err(),
            Some(Error::ConstantRateExceedsFrameLimit {
                frame_bytes: 4096,
                limit_bytes: 4095,
            })
        );
    }

    /// 预算有余时各帧偏移为 0：子流与固定量化逐字节相同，只差 TOC 的码率信令和帧尾填充（ADR-0011 第 6 条）。
    fn assert_non_binding(
        objects: &[ObjectMetadata],
        inputs: &[Vec<f32>],
        lfe: bool,
        bit_rates: &[u32],
    ) {
        for aspx in [false, true] {
            let fixed = dynamic_frames(aspx, lfe, objects, inputs);
            for &bit_rate in bit_rates {
                let rate = ConstantBitRate::new(bit_rate).expect("码率合法");
                let config = AjocConfig {
                    downmix: AjocDownmix::Dynamic,
                    aspx,
                    lfe,
                    rate: RateControl::Constant(rate),
                    ..CONFIG
                };
                let (frames, record) = encode_with(config, objects, inputs, 8192);
                assert_eq!(frames.len(), fixed.len());
                assert_eq!(record.constant_rate.len(), frames.len());
                let steps = frames.iter().zip(&fixed).zip(&record.constant_rate);
                for (k, ((cbr, fixed), step)) in (0_u64..).zip(steps) {
                    let context = format!("{bit_rate} bit/s，A-SPX {aspx}，LFE {lfe}，第 {k} 帧");
                    assert_eq!(Ok(cbr.len()), rate.frame_bytes(k), "{context}");
                    let (info, payload) = ajoc_sample_layout(cbr).expect("可读回");
                    let (fixed_info, fixed_payload) = ajoc_sample_layout(fixed).expect("可读回");
                    assert!(info.constant_rate, "{context}");
                    assert_eq!(
                        AjocSampleInfo {
                            constant_rate: false,
                            ..info
                        },
                        fixed_info,
                        "{context}"
                    );
                    assert_eq!(
                        cbr.get(payload.clone()),
                        fixed.get(fixed_payload),
                        "{context}"
                    );
                    let fill = cbr.get(payload.end..).expect("帧尾");
                    assert!(fill.iter().all(|&byte| byte == 0), "{context}");
                    let expected = ConstantRateFrame {
                        scale_factor_offset: 0,
                        refined_channels: [false; AJOC_CORE_CHANNELS],
                        fill_bytes: fill.len(),
                    };
                    assert_eq!(*step, expected, "{context}");
                }
            }
        }
    }

    #[test]
    fn non_binding_rates_keep_the_fixed_anchor_payloads() {
        let (objects, inputs) = anchors();
        assert_non_binding(&objects, &inputs, false, &[768_000, 1_500_000]);
        let with_lfe: Vec<_> = inputs.iter().cloned().chain([lfe_60_hz()]).collect();
        assert_non_binding(&objects, &with_lfe, true, &[768_000, 1_500_000]);
    }

    #[test]
    fn non_binding_rates_keep_the_fixed_pair_and_event15_payloads() {
        let weak = RoomPosition {
            x: 8.0 / 31.0 - 1.0,
            ..LEFT_FRONT
        };
        let loud = RoomPosition {
            x: 1.0,
            ..LEFT_FRONT
        };
        let pair = [fixed(weak, 0.0), fixed(loud, 0.0)];
        let pair_inputs = vec![
            pcm16_sine(16_687.5, 80.0, 45.0),
            pcm16_sine(16_687.5, 16_000.0, 0.0),
        ];
        let (anchor_objects, anchor_inputs) = anchors();
        let mut event15: Vec<_> = anchor_objects.iter().cycle().take(15).cloned().collect();
        let jump = |sample, x| Event {
            sample,
            duration: 0,
            target: RoomPosition { x, ..LEFT_FRONT },
        };
        event15.first_mut().expect("15 个对象").position.events =
            vec![jump(2081, 1.0), jump(8193, -1.0)];
        let event_inputs: Vec<_> = anchor_inputs.iter().cycle().take(15).cloned().collect();
        for (objects, inputs) in [(&pair[..], pair_inputs), (&event15[..], event_inputs)] {
            assert_non_binding(objects, &inputs, false, &[768_000]);
            let with_lfe: Vec<_> = inputs.iter().cloned().chain([lfe_60_hz()]).collect();
            assert_non_binding(objects, &with_lfe, true, &[768_000]);
        }
    }

    /// ADR-0011 码率探针的粉噪对象：mono_signals 的粉噪对第 k 个对象循环左移 `k × 13107` 个采样，
    /// 前五个位于五锚点，其余在标准精度网格上。
    fn pink_objects(count: usize) -> (Vec<ObjectMetadata>, Vec<Vec<f32>>) {
        use crate::test_noise::{PINK_SAMPLES, pink_noise};

        let pink = pink_noise(PINK_SAMPLES);
        let edge = 15.0 / 31.0;
        let grid = [
            (-1.0, 1.0),
            (1.0, 1.0),
            (0.0, 1.0),
            (-1.0, 0.0),
            (1.0, 0.0),
            (-1.0, -1.0),
            (1.0, -1.0),
            (-edge, 1.0),
            (edge, 1.0),
            (-1.0, edge),
            (1.0, edge),
            (0.0, -1.0),
            (-edge, 0.0),
            (edge, 0.0),
            (0.0, 0.0),
        ];
        (0..count)
            .zip(grid)
            .map(|(k, (x, y))| {
                let start = k.checked_mul(13_107).expect("不溢出");
                let (head, tail) = pink.split_at(start);
                let rotated = tail.iter().chain(head).copied().collect();
                (fixed(RoomPosition { x, y, z: 0.0 }, 0.0), rotated)
            })
            .unzip()
    }

    /// ADR-0018 第 6 条的 20 个粉噪对象：`pink_objects(15)` 之后，第 15 + j 个对象把同一粉噪循环左移
    /// `6553 + j × 13107` 个采样，落在前 15 个对象的移位之间。五个位置取标准精度网格上前 15 个对象未用的点：
    /// 后墙偏左、偏右，两侧墙偏后，以及中线上房间中央与前墙之间。
    fn pink_objects_twenty() -> (Vec<ObjectMetadata>, Vec<Vec<f32>>) {
        use crate::test_noise::{PINK_SAMPLES, pink_noise};

        let (mut objects, mut inputs) = pink_objects(15);
        let pink = pink_noise(PINK_SAMPLES);
        let edge = 15.0 / 31.0;
        let extra = [
            (-edge, -1.0),
            (edge, -1.0),
            (-1.0, -edge),
            (1.0, -edge),
            (0.0, edge),
        ];
        for (j, (x, y)) in extra.into_iter().enumerate() {
            let start = j
                .checked_mul(13_107)
                .and_then(|shift| shift.checked_add(6553))
                .expect("不溢出");
            let (head, tail) = pink.split_at(start);
            inputs.push(tail.iter().chain(head).copied().collect());
            objects.push(fixed(RoomPosition { x, y, z: 0.0 }, 0.0));
        }
        (objects, inputs)
    }

    /// 与 [`pink_objects_twenty`] 位置相同的 20 个正弦对象：第 k 个为 `375 × (k + 1)` Hz、幅度 4096 的 PCM16 正弦，在 2048 点
    /// 窗内两两正交。粉噪是全带信号，固定量化时有帧超出 8192 字节的子流上限，所以固定量化的结构性用例改用正弦。
    fn sine_objects_twenty() -> (Vec<ObjectMetadata>, Vec<Vec<f32>>) {
        let (objects, _) = pink_objects_twenty();
        let inputs = (1..=objects.len())
            .map(|k| {
                pcm16_sine(
                    375.0 * f64::from(u32::try_from(k).expect("20 个")),
                    4096.0,
                    0.0,
                )
            })
            .collect();
        (objects, inputs)
    }

    /// 前 `count` 个对象及其前 `samples` 个输入采样。
    fn first_objects(
        scene: &(Vec<ObjectMetadata>, Vec<Vec<f32>>),
        count: usize,
        samples: usize,
    ) -> (Vec<ObjectMetadata>, Vec<Vec<f32>>) {
        let (objects, inputs) = scene;
        let inputs = inputs
            .get(..count)
            .expect("对象数")
            .iter()
            .map(|input| input.get(..samples).expect("输入长度").to_vec())
            .collect();
        (objects.get(..count).expect("对象数").to_vec(), inputs)
    }

    /// ADR-0018：动态核心编 16–20 个上混对象，各帧 TOC 读回同一对象数和表 55 的最低等级，记录给出写出的值。
    /// 静态核心仍至多 15 个对象，动态核心至多 20 个。
    #[test]
    fn the_dynamic_core_takes_up_to_twenty_objects() {
        let sines = sine_objects_twenty();
        let pink = pink_objects_twenty();
        let dynamic = AjocConfig {
            downmix: AjocDownmix::Dynamic,
            ..CONFIG
        };
        let constant = AjocConfig {
            rate: RateControl::Constant(ConstantBitRate::new(768_000).expect("码率合法")),
            ..dynamic
        };
        for (count, md_compat) in [(15, 1), (16, 3), (17, 3), (18, 7), (19, 7), (20, 7)] {
            for (config, scene) in [(dynamic, &sines), (constant, &pink)] {
                let (objects, inputs) = first_objects(scene, count, 4096);
                let (frames, record) = encode_with(config, &objects, &inputs, 4096);
                // ceil((3392 + 4096) / 2048) = 4 帧。
                assert_eq!((frames.len(), record.frames), (4, 4));
                assert_eq!(record.md_compat, md_compat);
                for frame in &frames {
                    let info = ajoc_sample_info(frame).expect("TOC 可读");
                    assert_eq!(
                        (info.objects, info.md_compat, info.constant_rate),
                        (count, md_compat, config.rate != RateControl::Fixed)
                    );
                }
            }
        }
        let (objects, _) = &sines;
        let twenty_one: Vec<_> = objects.iter().chain(objects.first()).cloned().collect();
        assert_eq!(
            FiveChannelAjocEncoder::new(dynamic, &twenty_one).map(|_| ()),
            Err(Error::UnsupportedObjectCount {
                objects: 21,
                max: 20
            })
        );
        assert_eq!(
            FiveChannelAjocEncoder::new(CONFIG, objects.get(..16).expect("16 个")).map(|_| ()),
            Err(Error::UnsupportedObjectCount {
                objects: 16,
                max: 15
            })
        );
    }

    /// 指定的 `md_compat` 只改变各帧 TOC 中的 3 位：固定量化从第 25 位起，恒定码率多出 3 位 `wait_frames`，从第 28 位起。
    /// 记录给出写出的值。静态核心不能指定，动态核心指定的等级须能标示对象数（ADR-0018 第 3 条）。
    #[test]
    fn explicit_md_compat_changes_only_the_toc_field() {
        let sines = sine_objects_twenty();
        let pink = pink_objects_twenty();
        let bits =
            |frame: &[u8]| -> String { frame.iter().map(|byte| format!("{byte:08b}")).collect() };
        let constant = RateControl::Constant(ConstantBitRate::new(768_000).expect("码率合法"));
        for (count, level) in [(1, 7), (15, 2), (16, 4), (17, 7), (20, 4)] {
            for (rate, at, scene) in [(RateControl::Fixed, 25, &sines), (constant, 28, &pink)] {
                let (objects, inputs) = first_objects(scene, count, 4096);
                let config = AjocConfig {
                    downmix: AjocDownmix::Dynamic,
                    rate,
                    ..CONFIG
                };
                let (reference, _) = encode_with(config, &objects, &inputs, 4096);
                let explicit = AjocConfig {
                    md_compat: MdCompat::Level(level),
                    ..config
                };
                let (frames, record) = encode_with(explicit, &objects, &inputs, 4096);
                assert_eq!(record.md_compat, level);
                assert_eq!(frames.len(), reference.len());
                for (frame, reference) in frames.iter().zip(&reference) {
                    let mut expected = bits(reference);
                    expected.replace_range(at..at + 3, &format!("{level:03b}"));
                    assert_eq!(bits(frame), expected, "{count} 个对象，等级 {level}");
                }
            }
        }
        let (objects, _) = &sines;
        // 与其他只用于动态核心的写法相同，先于对象数报告。
        for count in [1, 16] {
            assert_eq!(
                FiveChannelAjocEncoder::new(
                    AjocConfig {
                        md_compat: MdCompat::Level(3),
                        ..CONFIG
                    },
                    objects.get(..count).expect("对象数")
                )
                .map(|_| ()),
                Err(Error::MdCompatNeedsDynamicCore)
            );
        }
        for (count, level, minimum) in [
            (1, 0, 1),
            (1, 5, 1),
            (1, 6, 1),
            (1, 8, 1),
            (16, 1, 3),
            (16, 2, 3),
            (18, 3, 7),
            (20, 3, 7),
        ] {
            let config = AjocConfig {
                downmix: AjocDownmix::Dynamic,
                md_compat: MdCompat::Level(level),
                ..CONFIG
            };
            assert_eq!(
                FiveChannelAjocEncoder::new(config, objects.get(..count).expect("对象数"))
                    .map(|_| ()),
                Err(Error::UnsupportedMdCompat {
                    md_compat: level,
                    objects: count,
                    minimum
                })
            );
        }
    }

    /// 15 个粉噪对象从零基采样 6979 起的 2048 点截片。
    fn shared_core_clip() -> (Vec<ObjectMetadata>, Vec<Vec<f32>>) {
        let (objects, inputs) = pink_objects(15);
        let clip = inputs
            .iter()
            .map(|samples| {
                samples
                    .get(6979..6979 + 2048)
                    .expect("截片在输入内")
                    .to_vec()
            })
            .collect();
        (objects, clip)
    }

    /// 送入整段截片，返回 `push` 写出的首帧。尾帧不在本对照之内，所以不调用 `finish`。
    fn first_constant_rate_frame(
        config: AjocConfig,
        objects: &[ObjectMetadata],
        inputs: &[Vec<f32>],
    ) -> Result<Vec<u8>> {
        let mut encoder = FiveChannelAjocEncoder::new(config, objects)?;
        let pieces: Vec<&[f32]> = inputs.iter().map(Vec::as_slice).collect();
        let frames = encoder.push(&pieces)?;
        Ok(frames.into_iter().next().expect("2048 个采样写出首帧"))
    }

    /// 从 15 对象截片的 SIMPLE 首帧读到 `ajoc_data()`，按对象、核心列、参数带还原频率差分。
    fn read_shared_clip_dry_indices(frame: &[u8]) -> Vec<u8> {
        use crate::ajoc::{AJOC_HCB_DRY_FINE_DF, AJOC_HCB_DRY_FINE_F0};
        use crate::asf::tests::{Reader, decode_mono_data, decode_two_channel_data, read_codeword};

        let (info, payload) = ajoc_sample_layout(frame).expect("TOC 和子流边界");
        assert_eq!(info.objects, 15);
        assert!(info.independent && info.constant_rate && !info.lfe && !info.aspx);
        assert_eq!(payload.end, frame.len(), "首帧没有填充");
        let substreams = frame.get(payload).expect("两个子流在帧内");
        let (size, body) = substreams
            .split_first_chunk::<2>()
            .expect("音频子流长度字段");
        let size = u16::from_be_bytes(*size);
        assert_eq!(size & 1, 0, "audio_size 无扩展位");
        let mut reader = Reader::new(body.get(..usize::from(size >> 1)).expect("音频载荷"));

        // audio_data_ajoc() 和动态核心（TS103190-2:v1.3.1:6.2.3.4、6.2.4.4）。
        assert_eq!(reader.bits(2), 0, "五路均活动，SIMPLE");
        decode_two_channel_data(&mut reader);
        assert_eq!(reader.bits(1), 0, "var_coding_config");
        decode_two_channel_data(&mut reader);
        decode_mono_data(&mut reader);
        assert_eq!(reader.bits(1), 1, "b_dmx_timing");
        assert_eq!(reader.bits(4), 1, "零起点，一个核心 OAMD 块");
        assert_eq!(reader.bits(8), 0, "块偏移与斜坡时长为零");
        for _ in 0..AJOC_CORE_CHANNELS {
            assert_eq!(reader.bits(2), 1, "活动对象、缺省增益");
            reader.bits(17); // 绝对 X、Y、Z 坐标
            assert_eq!(reader.bits(2), 3, "缺省区域和其他渲染属性");
            assert_eq!(reader.bits(13), 0x1080, "一字节附加表，关闭 trim");
        }
        // ajoc_ctrl_info()、ajoc_huff_data() 与伪代码 16（TS103190-2:v1.3.1:6.2.5、5.7.3.2）。
        assert_eq!(reader.bits(4), 0, "无 OAMD 扩展和去相关器");
        assert_eq!(reader.bits(15), 0x7fff, "15 个上混对象均存在");
        assert_eq!(reader.bits(2), 1, "一个数据点");
        assert_eq!(reader.bits(11), 0, "从时隙 0 一步切换");
        for _ in 0..info.objects {
            assert_eq!(reader.bits(5), 0, "23 个带、细量化、稠密矩阵");
        }
        assert_eq!(reader.bits(1), 1, "b_nodt");

        let mut indices = Vec::new();
        for _ in 0..info.objects {
            for _ in 0..AJOC_CORE_CHANNELS {
                let mut q = read_codeword(&mut reader, AJOC_HCB_DRY_FINE_F0.codes);
                indices.push(u8::try_from(q).expect("首带索引在 0–100 内"));
                for _ in 1..AJOC_PARAMETER_BANDS {
                    let delta = read_codeword(&mut reader, AJOC_HCB_DRY_FINE_DF.codes);
                    q = q.checked_add(delta).expect("两项均小于 101") % 101;
                    indices.push(u8::try_from(q).expect("索引在 0–100 内"));
                }
            }
        }
        assert_eq!(reader.bits(4), 8, "矩阵之后是下混 DE 配置");
        assert_eq!(reader.bits(15), 0, "没有对话对象");
        indices
    }

    /// 截片的 SIMPLE 首帧在 113250 bit/s 下预算 604 字节，首个可行偏移为 41、填充为零。独立按偏移 41
    /// 构造的帧与之逐字节相同，其 dry 细量化索引按对象、核心列、参数带顺序与探针登记的 SHA-256 一致。
    /// 预算降到 603 字节时，256 个偏移的最短帧仍需 604 字节（ADR-0011 第 6 条）。
    #[test]
    fn the_shared_core_clip_takes_the_first_fitting_offset() {
        use sha2::{Digest, Sha256};

        let (objects, clip) = shared_core_clip();
        let config = |bit_rate| AjocConfig {
            downmix: AjocDownmix::Dynamic,
            rate: RateControl::Constant(ConstantBitRate::new(bit_rate).expect("码率合法")),
            ..CONFIG
        };
        let frame = first_constant_rate_frame(config(113_250), &objects, &clip).expect("可行");
        let (parts, _) = expected_parts_with(&objects, &clip, PARAMETER_WINDOW_OFFSET, false, 41);
        let (spectra, dry, oamd) = parts.first().expect("首帧");
        let core = DynamicCore {
            spectra,
            aspx: None,
            lfe: None,
        };
        let expected = write_constant_rate_ajoc_frame(
            SequenceCounter::FIRST,
            core,
            AjocDryMatrix::dense(dry),
            oamd,
            604,
        )
        .expect("偏移 41 的帧为 604 字节");
        assert_eq!(frame, expected);
        let transmitted = read_shared_clip_dry_indices(&frame);
        assert_eq!(
            format!("{:x}", Sha256::digest(transmitted)),
            "80fccb810daf66da7db6e94845fd5402d113358af8d1cbb19f4d3e2cbb29c7de"
        );
        assert_eq!(
            first_constant_rate_frame(config(113_100), &objects, &clip),
            Err(Error::ConstantRateBudgetExceeded {
                frame: 0,
                budget_bytes: 603,
                required_bytes: 604,
            })
        );
    }

    /// 五锚点的宽带白噪声在上限 136 时会耗尽 16 KiB 试写容量，后续偏移仍可写入 768 kbps。
    #[test]
    fn constant_rate_retries_after_the_trial_writer_fills_up() {
        let (objects, _) = anchors();
        let inputs: Vec<Vec<f32>> = (0..5)
            .map(|seed| {
                let mut noise = crate::test_noise::Gaussian::new(seed);
                (0..4096)
                    .map(|_| (0.3 * noise.next()).clamp(-1.0, 1.0) as f32)
                    .collect()
            })
            .collect();
        let fixed = AjocConfig {
            downmix: AjocDownmix::Dynamic,
            scale_factor: 136,
            ..CONFIG
        };
        let mut encoder = FiveChannelAjocEncoder::new(fixed, &objects).expect("配置合法");
        let slices: Vec<_> = inputs.iter().map(Vec::as_slice).collect();
        assert!(matches!(
            encoder.push(&slices),
            Err(Error::CapacityExceeded {
                limit_bits: 131_072,
                ..
            })
        ));
        assert_eq!(encoder.frames_written(), 0);

        let config = AjocConfig {
            rate: RateControl::Constant(ConstantBitRate::new(768_000).expect("码率合法")),
            ..fixed
        };
        let (frames, record) = encode_with(config, &objects, &inputs, 4096);
        assert_eq!(frames.len(), 4);
        assert!(frames.iter().all(|frame| frame.len() == 4096));
        assert!(
            record
                .constant_rate
                .first()
                .expect("首帧记录")
                .scale_factor_offset
                > 0
        );
    }

    /// 上限 255 时四个静音声道的比例因子已饱和，活动声道仍能提高比例因子装入 128 kbps 的首帧。
    #[test]
    fn saturated_silent_channels_leave_room_for_the_active_one() {
        let (objects, inputs) = pink_objects(1);
        let first_block = [inputs
            .first()
            .expect("一个对象")
            .get(..2048)
            .expect("首块")
            .to_vec()];
        let config = AjocConfig {
            downmix: AjocDownmix::Dynamic,
            scale_factor: u8::MAX,
            rate: RateControl::Constant(ConstantBitRate::new(128_000).expect("码率合法")),
            ..CONFIG
        };
        let frame = first_constant_rate_frame(config, &objects, &first_block).expect("可行");
        assert_eq!(frame.len(), 682);
        assert!(ajoc_sample_info(&frame).is_some_and(|info| info.constant_rate));
        let fixed = AjocConfig {
            rate: RateControl::Fixed,
            ..config
        };
        let unconstrained = first_constant_rate_frame(fixed, &objects, &first_block).expect("可写");
        assert!(
            unconstrained.len() > 682,
            "固定量化的首帧 {} 字节",
            unconstrained.len()
        );
    }

    /// 余量细化只用于恒定码率（ADR-0019 第 4 条）：固定量化时无论哪种核心都报告新错误；静态核心的恒定码率仍报告
    /// 需要动态核心。
    #[test]
    fn refinement_needs_a_constant_rate() {
        let objects = [fixed(LEFT_FRONT, 0.0)];
        let refine = AjocConfig {
            allocation: CoreAllocation::RefineWithFill,
            ..CONFIG
        };
        let rate = RateControl::Constant(ConstantBitRate::new(768_000).expect("码率合法"));
        for downmix in [AjocDownmix::Static, AjocDownmix::Dynamic] {
            assert_eq!(
                FiveChannelAjocEncoder::new(AjocConfig { downmix, ..refine }, &objects).err(),
                Some(Error::CoreAllocationNeedsConstantRate)
            );
        }
        assert_eq!(
            FiveChannelAjocEncoder::new(AjocConfig { rate, ..refine }, &objects).err(),
            Some(Error::ConstantRateNeedsDynamicCore)
        );
        let dynamic = AjocConfig {
            downmix: AjocDownmix::Dynamic,
            rate,
            ..refine
        };
        assert!(FiveChannelAjocEncoder::new(dynamic, &objects).is_ok());
    }

    /// 合成的五路核心：不共享核心、23 带、细量化、不写去相关器。
    fn synthetic_core(
        lines: [[f64; LONG_BLOCK_LINES]; AJOC_CORE_CHANNELS],
        scale_factors: [u8; AJOC_CORE_CHANNELS],
    ) -> CoreLines<'static> {
        CoreLines {
            lines: lines.to_vec(),
            scale_factors: scale_factors.to_vec(),
            needs_core_noise: false,
            bands: AjocBands::FULL,
            quantization: AjocQuantization::Fine,
            wet: None,
        }
    }

    /// 标准差为 `sigma` 的高斯谱线。
    fn gaussian_lines(seed: u64, sigma: f64) -> [f64; LONG_BLOCK_LINES] {
        let mut noise = crate::test_noise::Gaussian::new(seed);
        core::array::from_fn(|_| sigma * noise.next())
    }

    /// 按定义计算的细化收益 `(e(Δ) − e(Δ − 1)) / E`：`e(δ)` 是按 `sf + δ` 量化再重建的谱域平方误差，`E` 是原谱能量。
    fn refinement_gain(lines: &[f64; LONG_BLOCK_LINES], scale_factor: u8, offset: u8) -> f64 {
        let error = |delta: u8| -> f64 {
            let scale_factor = scale_factor.saturating_add(delta);
            let quantized = quantize_lines(lines, scale_factor).expect("可量化");
            lines
                .iter()
                .zip(reconstruct_lines(&quantized, scale_factor))
                .map(|(source, decoded)| (source - decoded) * (source - decoded))
                .sum()
        };
        let energy: f64 = lines.iter().map(|x| x * x).sum();
        let finer = offset.checked_sub(1).expect("偏移大于 0");
        (error(offset) - error(finer)) / energy
    }

    /// 细化顺序（ADR-0019 第 2 条）：按收益从大到小，收益相等时保持 L、R、C、Ls、Rs 的顺序。零能量、收益为零（两档
    /// 都饱和到 255 或都量化为零）和 `Δ − 1` 下量化值不可表示的声道不参加。收益是平方误差的下降量与能量之比。
    #[test]
    fn refinement_ranks_channels_by_the_relative_error_reduction() {
        let loud = gaussian_lines(7, 1000.0);
        let weak = loud.map(|x| x / 16.0);
        let silent = [0.0; LONG_BLOCK_LINES];
        // Rs 的 254 + 4 与 254 + 3 都饱和到 255。
        let core = synthetic_core([loud, loud, silent, weak, loud], [100, 100, 100, 100, 254]);
        let (loud_gain, weak_gain) = (
            refinement_gain(&loud, 100, 4),
            refinement_gain(&weak, 100, 4),
        );
        assert!(
            weak_gain > loud_gain && loud_gain > 0.0,
            "{weak_gain} {loud_gain}"
        );
        assert!(refinement_gain(&loud, 254, 4).abs() < f64::MIN_POSITIVE);
        assert_eq!(core.refinement_order(4), Ok(vec![3, 0, 1]));

        // 180000 在比例因子 100 下需要大于 8191 的量化值，在 101 下可以表示。
        let mut peak = [0.0; LONG_BLOCK_LINES];
        *peak.first_mut().expect("谱线") = 180_000.0;
        assert_eq!(
            quantize_lines(&peak, 100),
            Err(Error::QuantizedLineOutOfRange {
                line: 0,
                scale_factor: 100
            })
        );
        assert!(quantize_lines(&peak, 101).is_ok());
        let faint = gaussian_lines(8, 1e-3);
        assert!(refinement_gain(&faint, 100, 1).abs() < f64::MIN_POSITIVE);
        let core = synthetic_core(
            [peak, faint, loud, silent, silent],
            [100; AJOC_CORE_CHANNELS],
        );
        assert_eq!(core.refinement_order(1), Ok(vec![2]));
        assert_eq!(core.refinement_order(0), Ok(Vec::new()));

        // 单条谱线 A、B：按平方误差和能量计算时 A 的收益较高；改按幅度归一或按误差幅度求和时两者顺序颠倒。
        let single = |value: f64| {
            let mut lines = [0.0; LONG_BLOCK_LINES];
            *lines.first_mut().expect("谱线") = value;
            lines
        };
        let (a, b) = (single(189.5), single(609.25));
        let (a_gain, b_gain) = (refinement_gain(&a, 100, 4), refinement_gain(&b, 100, 4));
        assert!(a_gain > b_gain && b_gain > 0.0, "{a_gain} {b_gain}");
        let core = synthetic_core([b, silent, silent, a, silent], [100; AJOC_CORE_CHANNELS]);
        assert_eq!(core.refinement_order(4), Ok(vec![3, 0]));
    }

    /// 一个对象、参数窗全零时的二阶矩和不独占的路由，供合成核心试写。
    fn silent_moments() -> (Vec<FrameMoments>, Vec<Vec<ObjectRoute>>) {
        let zero = || Box::new([0.0; PARAMETER_WINDOW]);
        let downmix = core::array::from_fn(|_| zero());
        let moments =
            DryMatrixEstimator::new(1, AjocBands::FULL).analyze(&downmix, &[zero()], None);
        (moments, vec![vec![ObjectRoute::Shared]])
    }

    fn priced_budget(bytes: usize) -> TrialBudget {
        // priced_length 只看比例因子和权重，不把 ASF 写入合成帧。
        TrialBudget {
            bytes,
            max_spectrum_bits: usize::MAX,
        }
    }

    /// 合成核心的试写帧长：100 字节，加上第 c 路比例因子每低于 255 一级的 `weights[c]` 字节。
    fn priced_length(
        weights: [usize; AJOC_CORE_CHANNELS],
        scale_factors: [u8; AJOC_CORE_CHANNELS],
    ) -> usize {
        scale_factors
            .into_iter()
            .zip(weights)
            .map(|(scale_factor, weight)| {
                weight
                    .checked_mul(usize::from(u8::MAX.saturating_sub(scale_factor)))
                    .expect("不溢出")
            })
            .sum::<usize>()
            .checked_add(100)
            .expect("不溢出")
    }

    /// 候选五路的比例因子。
    fn candidate_scale_factors(candidate: &Candidate) -> [u8; AJOC_CORE_CHANNELS] {
        candidate
            .spectra
            .each_ref()
            .map(LongFrameSpectrum::reference_scale_factor)
    }

    /// 合成核心在偏移 `offset` 下的比例因子：五路都从 100 起。
    fn priced_scale_factor(offset: u8) -> u8 {
        offset.checked_add(100).expect("不溢出")
    }

    /// 五路互不相关、标准差相同的高斯谱线，比例因子都为 100，偏移 `offset` 下各路细化一步的收益都为正。按细化顺序依次
    /// 给出每级 3、4、2、1、1 字节的代价，返回核心、细化顺序和逐路代价。统一偏移 Δ 的帧长为 `100 + 11 × (155 − Δ)`。
    fn priced_core(offset: u8) -> (CoreLines<'static>, Vec<usize>, [usize; AJOC_CORE_CHANNELS]) {
        let lines = [11, 12, 13, 14, 15].map(|seed| gaussian_lines(seed, 1000.0));
        let core = synthetic_core(lines, [100; AJOC_CORE_CHANNELS]);
        let order = core.refinement_order(offset).expect("可量化");
        let mut sorted = order.clone();
        sorted.sort_unstable();
        assert_eq!(sorted, [0, 1, 2, 3, 4]);
        let mut weights = [0; AJOC_CORE_CHANNELS];
        for (&channel, weight) in order.iter().zip([3, 4, 2, 1, 1]) {
            *weights.get_mut(channel).expect("核心声道") = weight;
        }
        (core, order, weights)
    }

    /// 细化顺序中排第 `ranks` 位的声道置真。
    fn ranked_channels(order: &[usize], ranks: &[usize]) -> [bool; AJOC_CORE_CHANNELS] {
        let mut refined = [false; AJOC_CORE_CHANNELS];
        for &rank in ranks {
            let channel = *order.get(rank).expect("细化顺序含五路");
            *refined.get_mut(channel).expect("核心声道") = true;
        }
        refined
    }

    /// 贪心细化（ADR-0019 第 2 条）：统一偏移 Δ 余 5 字节时，按细化顺序逐路在已接受的细化之上试写 Δ − 1。放得下
    /// （含恰好写满）才接受，放不下的声道之后仍继续试，每路至多一步。试写序列和选定的帧由代价独立推出。
    #[test]
    fn refinement_accepts_each_channel_that_still_fits() {
        let (moments, routes) = silent_moments();
        // 预算 1799 选 Δ = 1，1777 选 Δ = 3，都余 5 字节。逐路代价 3、4、2、1、1 时接受第 0、2 位，余量依次为
        // 2、2、0、0、0。
        let accepted = [0, 2];
        for (budget, offset) in [(1799, 1), (1777, 3)] {
            let (core, order, weights) = priced_core(offset);
            let mut trials = Vec::new();
            let choice = core
                .constant_rate(
                    priced_budget(budget),
                    0,
                    CoreAllocation::RefineWithFill,
                    &moments,
                    &routes,
                    |candidate| {
                        let scale_factors = candidate_scale_factors(candidate);
                        trials.push(scale_factors);
                        Ok(vec![0; priced_length(weights, scale_factors)])
                    },
                )
                .expect("可行");
            let finer = offset.checked_sub(1).expect("偏移大于 0");
            let mut expected: Vec<_> = (0..=offset)
                .map(|delta| [priced_scale_factor(delta); AJOC_CORE_CHANNELS])
                .collect();
            for rank in 0..AJOC_CORE_CHANNELS {
                // 第 rank 位的试写：排在它之前、已接受的声道，加上它自己。
                let ranks: Vec<usize> = accepted
                    .into_iter()
                    .filter(|&earlier| earlier < rank)
                    .chain([rank])
                    .collect();
                let trial = ranked_channels(&order, &ranks);
                expected.push(
                    trial.map(|refined| priced_scale_factor(if refined { finer } else { offset })),
                );
            }
            assert_eq!(trials, expected, "Δ = {offset}");
            assert_eq!(choice.offset, offset);
            assert_eq!(choice.refined, ranked_channels(&order, &accepted));
            assert_eq!(choice.frame.len(), budget);
        }
    }

    /// 只按统一偏移试写的情形（ADR-0019 第 2 条）：统一偏移为 0、帧恰好写满预算，或分配为统一偏移。
    #[test]
    fn refinement_needs_a_raised_offset_and_fill() {
        let (moments, routes) = silent_moments();
        let (core, _, weights) = priced_core(3);
        for (budget, allocation, offset) in [
            (1810, CoreAllocation::RefineWithFill, 0),
            (1772, CoreAllocation::RefineWithFill, 3),
            (1777, CoreAllocation::Uniform, 3),
        ] {
            let mut trials = Vec::new();
            let choice = core
                .constant_rate(
                    priced_budget(budget),
                    0,
                    allocation,
                    &moments,
                    &routes,
                    |candidate| {
                        let scale_factors = candidate_scale_factors(candidate);
                        trials.push(scale_factors);
                        Ok(vec![0; priced_length(weights, scale_factors)])
                    },
                )
                .expect("可行");
            let expected: Vec<_> = (0..=offset)
                .map(|delta| [priced_scale_factor(delta); AJOC_CORE_CHANNELS])
                .collect();
            let context = format!("预算 {budget}，{allocation:?}");
            assert_eq!(trials, expected, "{context}");
            assert_eq!(choice.offset, offset, "{context}");
            assert_eq!(choice.refined, [false; AJOC_CORE_CHANNELS], "{context}");
            let uniform = [priced_scale_factor(offset); AJOC_CORE_CHANNELS];
            assert_eq!(
                choice.frame.len(),
                priced_length(weights, uniform),
                "{context}"
            );
        }
    }

    /// 细化试写报告子流超限、量化值不可表示，或写入器在已覆盖预算的容量内用满时，只放弃该声道；容量小于预算或其他
    /// 错误照常返回（ADR-0019 第 2 条）。
    #[test]
    fn refinement_skips_only_the_rejected_trials() {
        let (moments, routes) = silent_moments();
        let (core, order, weights) = priced_core(3);
        let first = *order.first().expect("细化顺序含五路");
        // 预算 1777 选 Δ = 3；首位声道的细化试写报告 `error`，其余按代价计长。
        let run = |error: Error| {
            core.constant_rate(
                priced_budget(1777),
                0,
                CoreAllocation::RefineWithFill,
                &moments,
                &routes,
                |candidate| {
                    let scale_factors = candidate_scale_factors(candidate);
                    if scale_factors.get(first) == Some(&102) && scale_factors.contains(&103) {
                        return Err(error);
                    }
                    Ok(vec![0; priced_length(weights, scale_factors)])
                },
            )
        };
        for error in [
            Error::SubstreamPayloadTooLarge {
                bytes: 8193,
                limit_bytes: 8192,
            },
            Error::QuantizedLineOutOfRange {
                line: 0,
                scale_factor: 102,
            },
            Error::CapacityExceeded {
                limit_bits: 14_216,
                required_bits: 14_217,
            },
        ] {
            let choice = run(error).expect("只放弃首位声道");
            // 余下的代价 4、2、1、1 依次接受、放弃、接受、放弃。
            assert_eq!(choice.offset, 3, "{error:?}");
            assert_eq!(
                choice.refined,
                ranked_channels(&order, &[1, 3]),
                "{error:?}"
            );
            assert_eq!(choice.frame.len(), 1777, "{error:?}");
        }
        for error in [
            Error::CapacityExceeded {
                limit_bits: 14_215,
                required_bits: 14_217,
            },
            Error::CapacityTooLarge {
                limit_bytes: usize::MAX,
            },
        ] {
            assert_eq!(run(error).err(), Some(error));
        }
    }

    /// 恒定码率帧 `frames` 逐帧等于按记录独立构造的帧：第 k 帧第 c 路的比例因子加 `Δ_k`，细化的声道加 `Δ_k − 1`，
    /// dry 按这些偏移下的核心误差求解（ADR-0019 第 2 条）。返回各帧的 dry 行。
    fn assert_refined_frames(
        objects: &[ObjectMetadata],
        inputs: &[Vec<f32>],
        rate: ConstantBitRate,
        frames: &[Vec<u8>],
        record: &AjocRecord,
    ) -> Vec<Vec<AjocDryRow>> {
        let offsets: Vec<[u8; AJOC_CORE_CHANNELS]> = record
            .constant_rate
            .iter()
            .map(|step| {
                step.refined_channels.map(|refined| {
                    step.scale_factor_offset
                        .checked_sub(u8::from(refined))
                        .expect("只在偏移大于 0 时细化")
                })
            })
            .collect();
        let expected = expected_frames(
            objects,
            inputs,
            PARAMETER_WINDOW_OFFSET,
            false,
            |k, channel| {
                let k = usize::try_from(k).expect("帧号");
                *offsets
                    .get(k)
                    .and_then(|offsets| offsets.get(channel))
                    .expect("逐帧逐路的偏移")
            },
            PLAIN,
        );
        assert_eq!(frames.len(), expected.parts.len());
        let mut counter = SequenceCounter::FIRST;
        for ((k, frame), (spectra, dry, oamd)) in (0_u64..).zip(frames).zip(&expected.parts) {
            let core = DynamicCore {
                spectra,
                aspx: None,
                lfe: None,
            };
            let budget = rate.frame_bytes(k).expect("预算");
            let independent = write_constant_rate_ajoc_frame(
                counter,
                core,
                AjocDryMatrix::dense(dry),
                oamd,
                budget,
            )
            .expect("放得下预算");
            assert_eq!(*frame, independent, "第 {k} 帧");
            counter = counter.next();
        }
        expected.parts.into_iter().map(|(_, dry, _)| dry).collect()
    }

    /// ADR-0019 第 5 条：五锚点粉噪按 1、1/2、1/4、1/16、1/64 排列电平，在 256 kbps 下逐帧比较两种分配。各帧的统一
    /// 偏移相同，记录的填充等于帧尾实际的零字节数；偏移为 0 或统一偏移不留填充的帧不细化，没有接受细化的帧与统一
    /// 偏移逐字节相同。细化后的帧可能变短，逐帧填充不一定减少；这组输入至少一帧细化，填充合计少于统一偏移，且各帧
    /// 等于独立构造。
    #[test]
    fn refinement_spends_the_fill_of_raised_frames() {
        let (objects, inputs) = pink_objects(5);
        let inputs: Vec<Vec<f32>> = inputs
            .iter()
            .zip([1.0_f32, 2.0, 4.0, 16.0, 64.0])
            .map(|(input, divisor)| {
                let head = input.get(..8192).expect("粉噪长于 8192 个采样");
                head.iter().map(|&sample| sample / divisor).collect()
            })
            .collect();
        let rate = ConstantBitRate::new(256_000).expect("码率合法");
        let uniform = AjocConfig {
            downmix: AjocDownmix::Dynamic,
            rate: RateControl::Constant(rate),
            ..CONFIG
        };
        let refine = AjocConfig {
            allocation: CoreAllocation::RefineWithFill,
            ..uniform
        };
        let (plain, plain_record) = encode_with(uniform, &objects, &inputs, 8192);
        let (frames, record) = encode_with(refine, &objects, &inputs, 8192);
        assert_eq!(frames.len(), plain.len());
        let steps = record.constant_rate.iter().zip(&plain_record.constant_rate);
        for (k, ((frame, plain_frame), (step, plain_step))) in
            frames.iter().zip(&plain).zip(steps).enumerate()
        {
            assert_eq!(
                step.scale_factor_offset, plain_step.scale_factor_offset,
                "第 {k} 帧"
            );
            assert_eq!(plain_step.refined_channels, [false; AJOC_CORE_CHANNELS]);
            let (_, payload) = ajoc_sample_layout(frame).expect("可读回");
            let fill = frame.get(payload.end..).expect("帧尾");
            assert!(fill.iter().all(|&byte| byte == 0), "第 {k} 帧");
            assert_eq!(step.fill_bytes, fill.len(), "第 {k} 帧");
            if step.scale_factor_offset == 0 || plain_step.fill_bytes == 0 {
                assert_eq!(
                    step.refined_channels, [false; AJOC_CORE_CHANNELS],
                    "第 {k} 帧"
                );
            }
            if !step.refined_channels.contains(&true) {
                assert_eq!(frame, plain_frame, "第 {k} 帧");
                assert_eq!(step, plain_step, "第 {k} 帧");
            }
        }
        assert!(
            record
                .constant_rate
                .iter()
                .any(|step| step.refined_channels.contains(&true))
        );
        let total_fill = |record: &AjocRecord| -> usize {
            record
                .constant_rate
                .iter()
                .map(|step| step.fill_bytes)
                .sum()
        };
        assert!(total_fill(&record) < total_fill(&plain_record));
        assert_refined_frames(&objects, &inputs, rate, &frames, &record);
    }

    /// 同上，15 个粉噪对象在 128 kbps 下共享核心：dry 按细化后的核心误差重估，至少一个细化帧的 dry 与只按统一偏移
    /// 求解时不同（ADR-0019 第 2 条）。
    #[test]
    fn refinement_resolves_the_shared_dry_rows() {
        let (objects, inputs) = pink_objects(MAX_AJOC_OBJECTS);
        let inputs: Vec<Vec<f32>> = inputs
            .iter()
            .map(|input| input.get(..8192).expect("粉噪长于 8192 个采样").to_vec())
            .collect();
        let rate = ConstantBitRate::new(128_000).expect("码率合法");
        let config = AjocConfig {
            downmix: AjocDownmix::Dynamic,
            rate: RateControl::Constant(rate),
            allocation: CoreAllocation::RefineWithFill,
            ..CONFIG
        };
        let (frames, record) = encode_with(config, &objects, &inputs, 8192);
        let refined = assert_refined_frames(&objects, &inputs, rate, &frames, &record);
        let uniform = expected_frames(
            &objects,
            &inputs,
            PARAMETER_WINDOW_OFFSET,
            false,
            |k, _| {
                let k = usize::try_from(k).expect("帧号");
                record
                    .constant_rate
                    .get(k)
                    .expect("逐帧记录")
                    .scale_factor_offset
            },
            PLAIN,
        );
        let changed = refined
            .iter()
            .zip(&uniform.parts)
            .zip(&record.constant_rate)
            .filter(|((dry, (_, uniform_dry, _)), step)| {
                step.refined_channels.contains(&true) && *dry != uniform_dry
            })
            .count();
        assert!(changed > 0);
    }

    /// ADR-0005 的整周期余弦，端点镜像延拓后可通过 LFE 预检。
    fn lfe_cosine_300_hz() -> Vec<f32> {
        let amplitude = libm::pow(10.0, -6.0 / 20.0);
        (0..102_400_u32)
            .map(|n| {
                let time = (f64::from(n) + 0.5) / 48_000.0;
                (amplitude * libm::cos(core::f64::consts::TAU * 300.0 * time)) as f32
            })
            .collect()
    }

    /// 以两档上限从 PCM 送入动态核心。哈希取自 DRP、ICLForge 独立实解过的 macinencode ajoc 输出。
    #[test]
    fn encodes_the_300_hz_lfe_through_push_and_finish() {
        use sha2::{Digest, Sha256};

        let cosine = lfe_cosine_300_hz();
        let inputs = [vec![0.0; cosine.len()], cosine];
        let objects = [fixed(
            RoomPosition {
                x: 0.0,
                y: 1.0,
                z: 0.0,
            },
            0.0,
        )];
        for (scale_factor, aspx, sha256) in [
            (
                136,
                false,
                "c9feaba19c85dedbdc9893ea316e9182c99b87c902fcebd9055d79a032b1f4b7",
            ),
            (
                136,
                true,
                "45c027ba83c7a21b32330bb662bfa4cb5c28fc6164ba3780b9cb28773413c69d",
            ),
            (
                160,
                false,
                "f9e523d69fe961c2f70a7fbdc56ae2990cc7bd139542b698f6ed710cc2e271d5",
            ),
            (
                160,
                true,
                "11a36fad0b5a233deb2310d5822b304d0b0fd55e2bed5112dfb4f635c8e27436",
            ),
        ] {
            let config = AjocConfig {
                downmix: AjocDownmix::Dynamic,
                lfe: true,
                aspx,
                scale_factor,
                ..CONFIG
            };
            let (frames, record) = encode_with(config, &objects, &inputs, 3000);
            assert_eq!((record.input_samples, record.frames), (102_400, 52));
            let hash = Sha256::digest(sync_stream(&frames));
            assert_eq!(
                format!("{hash:x}"),
                sha256,
                "上限 {scale_factor}，A-SPX {aspx}"
            );
        }
    }

    /// 同一记录只有 300 Hz LFE 发声的受控流：ADR-0005 补测的 float32 偶延拓余弦，按单声道分帧取上限 160 的 LFE 谱，
    /// 与声道式 5.1 编码器的 LFE 谱位串相同。五路核心为参考比例因子 126 的零谱，唯一的上混对象是 (31, 0, 0) 的静音中置，
    /// dry 全取 60。编码器对静音中置写的核心比例因子为上限 160、dry 为零增益 50，所以这条流由测试拼出。
    #[test]
    fn lfe_only_300_hz_control_matches_the_registered_hashes() {
        use sha2::{Digest, Sha256};

        let cosine = lfe_cosine_300_hz();
        let mdct = LongFrameMdct::new();
        let frames = (MONO_DELAY + 102_400).div_ceil(HOP);
        let core = [126; AJOC_CORE_CHANNELS].map(LongFrameSpectrum::zero);
        let rows = vec![[[60; AJOC_PARAMETER_BANDS]; AJOC_CORE_CHANNELS]];
        let centre = crate::oamd::ObjectProperties {
            gain: crate::oamd::ObjectGain::UNITY,
            position: ObjectPosition::new(31, 0, 0).expect("网格"),
        };
        let oamd = OamdFrame::new(
            0,
            vec![crate::oamd::OamdBlock::new(0, 0, vec![centre]).expect("块")],
        )
        .expect("帧");
        let mut raw_frames = Vec::new();
        let mut counter = SequenceCounter::FIRST;
        for k in 0..frames {
            // 第 k 帧的长块覆盖输入 [(k − 1) × 2048, (k + 1) × 2048)，输入外补零。
            let start = usize::try_from(k).expect("短流").saturating_mul(2048);
            let block: [f64; LONG_BLOCK_WINDOW] = core::array::from_fn(|j| {
                (start + j)
                    .checked_sub(2048)
                    .and_then(|n| cosine.get(n))
                    .map_or(0.0, |&sample| f64::from(sample) * ASF_UNITS_PER_FULL_SCALE)
            });
            let lfe = lfe_spectrum(&mdct, &block, 160).expect("LFE 谱");
            let audio = DynamicCore {
                spectra: &core,
                aspx: None,
                lfe: Some(&lfe),
            };
            raw_frames.push(
                write_dynamic_ajoc_frame(
                    counter,
                    audio,
                    AjocDryMatrix::dense(&rows),
                    &oamd,
                    16_384,
                )
                .expect("写帧"),
            );
            counter = counter.next();
        }
        assert_eq!(raw_frames.len(), 52);
        let hash = |bytes: &[u8]| format!("{:x}", Sha256::digest(bytes));
        assert_eq!(
            hash(&sync_stream(&raw_frames)),
            "d743fa5767a655b4f491f61364cc6ed3a6080d089c41de6f0479a00878eaed04"
        );
        assert_eq!(
            hash(&with_preroll(&raw_frames)),
            "e9bf722e1d6651b73a52d714bd1d1c9bdba8a369063f706e58e2f8a1dad8d414"
        );
    }

    /// 五锚点的前 6144 个采样，另加一个零输入、增益静音的对象。静音对象不计入独占路由，锚点仍各占一路核心。
    fn anchors_with_a_silent_object() -> (Vec<ObjectMetadata>, Vec<Vec<f32>>) {
        let (mut objects, mut inputs) = anchors();
        for input in &mut inputs {
            input.truncate(6144);
        }
        objects.push(fixed(LEFT_FRONT, f64::NEG_INFINITY));
        inputs.push(vec![0.0; 6144]);
        (objects, inputs)
    }

    /// 前 `count` 位的位串。
    fn leading_bits(bytes: &[u8], count: usize) -> String {
        bytes
            .iter()
            .flat_map(|byte| (0..8).rev().map(move |shift| (byte >> shift) & 1 == 1))
            .take(count)
            .map(|bit| if bit { '1' } else { '0' })
            .collect()
    }

    /// 读动态核心 SIMPLE 的独立帧，返回 `ajoc()` 之前的音频载荷位串，以及独立读出的 A-JOC 参数。
    fn read_simple_frame(
        frame: &[u8],
        objects: usize,
    ) -> (String, crate::frame::tests::ajoc_parameters::ReadAjoc) {
        use crate::asf::tests::{Reader, decode_mono_data, decode_two_channel_data};
        use crate::frame::tests::ajoc_parameters::read_ajoc;

        let (info, payload) = ajoc_sample_layout(frame).expect("TOC 和子流边界");
        assert!(info.independent && !info.lfe && !info.aspx);
        assert_eq!(info.objects, objects);
        let substreams = frame.get(payload).expect("子流在帧内");
        let (size, body) = substreams
            .split_first_chunk::<2>()
            .expect("音频子流长度字段");
        let size = u16::from_be_bytes(*size);
        assert_eq!(size & 1, 0, "audio_size 无扩展位");
        let audio = body.get(..usize::from(size >> 1)).expect("音频载荷");
        let mut reader = Reader::new(audio);
        assert_eq!(reader.bits(2), 0, "五路均活动，SIMPLE");
        decode_two_channel_data(&mut reader);
        assert_eq!(reader.bits(1), 0, "var_coding_config");
        decode_two_channel_data(&mut reader);
        decode_mono_data(&mut reader);
        assert_eq!(reader.bits(1), 1, "b_dmx_timing");
        assert_eq!(reader.bits(4), 1, "零起点，一个核心 OAMD 块");
        assert_eq!(reader.bits(8), 0, "块偏移与斜坡时长为零");
        for _ in 0..AJOC_CORE_CHANNELS {
            assert_eq!(reader.bits(2), 1, "活动对象、缺省增益");
            reader.bits(17);
            assert_eq!(reader.bits(2), 3, "缺省区域和其他渲染属性");
            assert_eq!(reader.bits(13), 0x1080, "一字节附加表，关闭 trim");
        }
        assert_eq!(reader.bits(1), 0, "b_oamd_extension_present");
        let prefix = leading_bits(audio, reader.tell());
        (prefix, read_ajoc(&mut reader, objects))
    }

    /// ADR-0012 的写法、ADR-0013 的粗量化、ADR-0014 的第二个数据点、ADR-0015 的去相关器和 ADR-0016 的带数约简只用于
    /// 动态核心；缺省写法即 ADR-0008。编码器至多写 3 个去相关器，带数约简不能与去相关器同用。
    #[test]
    fn parameter_coding_needs_the_dynamic_core() {
        let (objects, _) = anchors();
        assert_eq!(AjocParameterCoding::default(), AjocParameterCoding::DENSE);
        assert_eq!(AjocDataPoints::default(), AjocDataPoints::One);
        for coding in [
            AjocParameterCoding {
                bands: AjocBands::new(7).expect("表 78 的带数").into(),
                ..AjocParameterCoding::DENSE
            },
            AjocParameterCoding {
                sparse: true,
                ..AjocParameterCoding::DENSE
            },
            AjocParameterCoding {
                absent_objects: true,
                ..AjocParameterCoding::DENSE
            },
            AjocParameterCoding {
                quantization: AjocQuantization::Coarse,
                ..AjocParameterCoding::DENSE
            },
            AjocParameterCoding {
                data_points: AjocDataPoints::Two,
                ..AjocParameterCoding::DENSE
            },
            AjocParameterCoding {
                decorrelators: 1,
                ..AjocParameterCoding::DENSE
            },
            AjocParameterCoding {
                decorrelators: 3,
                ..AjocParameterCoding::DENSE
            },
            AjocParameterCoding {
                reduce_bands: true,
                ..AjocParameterCoding::DENSE
            },
            AjocParameterCoding {
                smoothing: 1,
                ..AjocParameterCoding::DENSE
            },
            AjocParameterCoding {
                smoothing: 15,
                data_points: AjocDataPoints::Two,
                ..AjocParameterCoding::DENSE
            },
        ] {
            let config = AjocConfig {
                parameters: coding,
                ..CONFIG
            };
            assert_eq!(
                FiveChannelAjocEncoder::new(config, &objects).map(|_| ()),
                Err(Error::ParameterCodingNeedsDynamicCore)
            );
            let dynamic = AjocConfig {
                downmix: AjocDownmix::Dynamic,
                ..config
            };
            assert!(FiveChannelAjocEncoder::new(dynamic, &objects).is_ok());
        }
        for decorrelators in [4, 7, u8::MAX] {
            let config = AjocConfig {
                downmix: AjocDownmix::Dynamic,
                parameters: AjocParameterCoding {
                    decorrelators,
                    ..AjocParameterCoding::DENSE
                },
                ..CONFIG
            };
            assert_eq!(
                FiveChannelAjocEncoder::new(config, &objects).map(|_| ()),
                Err(Error::UnsupportedDecorrelatorCount {
                    decorrelators,
                    max: 3
                })
            );
        }
        // 带数约简不能与去相关器同用（ADR-0016 第 1 条）。
        for decorrelators in 1..=3 {
            let config = AjocConfig {
                downmix: AjocDownmix::Dynamic,
                parameters: AjocParameterCoding {
                    decorrelators,
                    reduce_bands: true,
                    ..AjocParameterCoding::DENSE
                },
                ..CONFIG
            };
            assert_eq!(
                FiveChannelAjocEncoder::new(config, &objects).map(|_| ()),
                Err(Error::AjocBandReductionWithDecorrelators)
            );
        }
        // 时间平滑强度至多 15（ADR-0017 第 5 条），可与其他写法同用。
        for smoothing in [16, 200, u8::MAX] {
            let config = AjocConfig {
                downmix: AjocDownmix::Dynamic,
                parameters: AjocParameterCoding {
                    smoothing,
                    ..AjocParameterCoding::DENSE
                },
                ..CONFIG
            };
            assert_eq!(
                FiveChannelAjocEncoder::new(config, &objects).map(|_| ()),
                Err(Error::UnsupportedDrySmoothing { smoothing, max: 15 })
            );
        }
        let combined = AjocConfig {
            downmix: AjocDownmix::Dynamic,
            parameters: AjocParameterCoding {
                smoothing: 15,
                decorrelators: 3,
                data_points: AjocDataPoints::Two,
                ..AjocParameterCoding::DENSE
            },
            ..CONFIG
        };
        assert!(FiveChannelAjocEncoder::new(combined, &objects).is_ok());
    }

    /// 稀疏矩阵与对象缺席只改写法：核心与核心 OAMD 逐位相同，独立读回的 dry 索引与稠密写法相同。23 带的零行省
    /// 23 位，多于 5 个存在标志，所以每个零行都省略；锚点在有信号的帧只写一路。静音对象从第 1 帧起缺席。
    /// 编码记录的 dry 位数等于读出的位数。
    /// 缺席要求 dry 与 wet 行都为零（ADR-0015 第 2 条）：dry 全为零、第二个数据点仍有一个 wet 索引的对象不算静音。
    #[test]
    fn objects_with_wet_rows_are_not_silent() {
        let zero_dry = [[FINE_DRY_ZERO; AJOC_PARAMETER_BANDS]; AJOC_CORE_CHANNELS];
        let zero_wet =
            [[FINE_WET_ZERO; AJOC_PARAMETER_BANDS]; crate::frame::AJOC_MAX_DECORRELATORS];
        let mut active = zero_wet;
        *active
            .first_mut()
            .and_then(|row| row.last_mut())
            .expect("第一路末带") = 21;
        let without = FrameDry {
            points: vec![vec![zero_dry; 3]],
            wet: Vec::new(),
        };
        assert_eq!(without.silent(), [true; 3]);
        let with = FrameDry {
            points: vec![vec![zero_dry; 3]; 2],
            wet: vec![vec![zero_wet; 3], vec![zero_wet, active, zero_wet]],
        };
        assert_eq!(with.silent(), [true, false, true]);
    }

    #[test]
    fn sparse_rows_and_absent_objects_keep_the_dense_parameters() {
        let (objects, inputs) = anchors_with_a_silent_object();
        let dynamic = AjocConfig {
            downmix: AjocDownmix::Dynamic,
            ..CONFIG
        };
        let (dense, dense_record) = encode_with(dynamic, &objects, &inputs, 6144);
        let coding = AjocParameterCoding {
            sparse: true,
            absent_objects: true,
            ..AjocParameterCoding::DENSE
        };
        let config = AjocConfig {
            parameters: coding,
            ..dynamic
        };
        let (written, record) = encode_with(config, &objects, &inputs, 6144);
        assert_eq!(written.len(), 5);
        assert_eq!((dense.len(), record.parameters), (5, coding));
        let mut single_rows = 0;
        for (k, (dense_frame, frame)) in dense.iter().zip(&written).enumerate() {
            let (dense_core, dense_read) = read_simple_frame(dense_frame, 6);
            let (core, read) = read_simple_frame(frame, 6);
            assert_eq!(core, dense_core, "第 {k} 帧的核心与核心 OAMD");
            assert_eq!(read.rows, dense_read.rows, "第 {k} 帧还原的 dry 索引");
            assert!(dense_read.masks.iter().all(Option::is_none));
            assert_eq!(read.present, [true, true, true, true, true, k == 0]);
            let mut zero_rows = 0_usize;
            for (row, mask) in dense_read.rows.iter().zip(&read.masks).take(5) {
                let zero: Vec<bool> = row
                    .iter()
                    .map(|values| values.iter().all(|&q| q == FINE_DRY_ZERO))
                    .collect();
                let mask = mask.expect("锚点至少有 4 个零行");
                assert!(
                    zero.iter()
                        .zip(mask)
                        .all(|(&zero, present)| zero != present)
                );
                single_rows += usize::from(mask.iter().filter(|&&present| present).count() == 1);
                zero_rows += zero.iter().filter(|&&zero| zero).count();
            }
            // 静音对象第 0 帧的五行都省略，之后整个对象不写。
            zero_rows += AJOC_CORE_CHANNELS;
            assert_eq!(
                (read.dry_bits, dense_read.dry_bits),
                (
                    *record.dry_bits.get(k).expect("逐帧记录"),
                    *dense_record.dry_bits.get(k).expect("逐帧记录")
                )
            );
            assert_eq!(
                dense_read.dry_bits - read.dry_bits,
                23 * zero_rows,
                "第 {k} 帧"
            );
        }
        // 末帧的参数窗已越过输入末尾，锚点的五行都为零；其余四帧各有 5 个锚点只写一路。
        assert_eq!(single_rows, 4 * 5);
    }

    /// 固定增益的对象只在后一半独占一路时，由第二个数据点按后一半的路由核对增益，比单数据点早一帧报告（ADR-0014
    /// 第 4 条）。对象 0 以 12 dB 从与对象 1 共用的右前于采样 3584 跳到左后：第 2 帧参数窗的后一半 `[3808, 5407]`
    /// 只有左后，整窗要到第 3 帧才只有左后。对象 1 的 0 dB 在独占时没有偏差。
    #[test]
    fn the_second_point_checks_the_gain_of_its_own_half() {
        let right = RoomPosition {
            x: 1.0,
            ..LEFT_FRONT
        };
        let mut moving = fixed(right, 12.0);
        moving.position.events.push(Event {
            sample: 3584,
            duration: 0,
            target: RoomPosition {
                x: -1.0,
                y: 0.0,
                z: 0.0,
            },
        });
        let objects = [moving, fixed(right, 0.0)];
        let inputs = [pcm(12_288, 7, 4500.0), pcm(12_288, 9, 1500.0)];
        for (data_points, first_frame) in [(AjocDataPoints::One, 3), (AjocDataPoints::Two, 2)] {
            let config = AjocConfig {
                downmix: AjocDownmix::Dynamic,
                parameters: AjocParameterCoding {
                    data_points,
                    ..AjocParameterCoding::DENSE
                },
                ..CONFIG
            };
            let (_, record) = encode_with(config, &objects, &inputs, 12_288);
            let reported: Vec<_> = record
                .gain_deviations
                .iter()
                .map(|deviation| (deviation.object, deviation.gain_db, deviation.first_frame))
                .collect();
            assert_eq!(reported, [(0, 12, first_frame)], "{data_points:?}");
            let predicted = record.gain_deviations.first().expect("一项").predicted_db;
            assert!((predicted - 1.550903).abs() < 1e-6, "{data_points:?}");
        }
    }

    /// 固定锚点在前后两半都独占一路核心，增益固定，按半窗求得的两个数据点都等于整窗的单数据点解（ADR-0014 第 4 条）。
    /// 稀疏矩阵与缺席照常生效：核心与核心 OAMD 逐位相同，两个数据点读回的索引与掩码都与单数据点相同，静音对象从第 1 帧
    /// 起缺席。I 帧的第二个数据点逐行写 `diff_type = 0` 再写同样的频率差分码字，所以 dry 位数是单数据点的两倍加上写出
    /// 的行数。编码记录的 dry 位数等于读出的位数。
    #[test]
    fn stationary_anchors_repeat_the_single_point_rows() {
        let (objects, inputs) = anchors_with_a_silent_object();
        let one = AjocConfig {
            downmix: AjocDownmix::Dynamic,
            parameters: AjocParameterCoding {
                sparse: true,
                absent_objects: true,
                ..AjocParameterCoding::DENSE
            },
            ..CONFIG
        };
        let two = AjocConfig {
            parameters: AjocParameterCoding {
                data_points: AjocDataPoints::Two,
                ..one.parameters
            },
            ..one
        };
        let (single, single_record) = encode_with(one, &objects, &inputs, 6144);
        let (double, record) = encode_with(two, &objects, &inputs, 6144);
        assert_eq!(record.parameters, two.parameters);
        assert_eq!(double.len(), single.len());
        for (k, (single_frame, frame)) in single.iter().zip(&double).enumerate() {
            let (single_core, single_read) = read_simple_frame(single_frame, 6);
            let (core, read) = read_simple_frame(frame, 6);
            assert_eq!(core, single_core, "第 {k} 帧的核心与核心 OAMD");
            assert!(single_read.second.is_none());
            let second = read.second.as_ref().expect("两个数据点");
            assert_eq!(second.start, 16);
            assert_eq!(
                (&read.rows, &second.rows),
                (&single_read.rows, &single_read.rows),
                "第 {k} 帧"
            );
            assert_eq!(
                (&read.present, &read.masks),
                (&single_read.present, &single_read.masks),
                "第 {k} 帧"
            );
            assert_eq!(read.present, [true, true, true, true, true, k == 0]);
            let written_rows: usize = read
                .present
                .iter()
                .zip(&read.masks)
                .filter(|&(&present, _)| present)
                .map(|(_, mask)| {
                    mask.map_or(AJOC_CORE_CHANNELS, |mask| {
                        mask.iter().filter(|&&present| present).count()
                    })
                })
                .sum();
            assert_eq!(
                Some(read.dry_bits),
                single_read
                    .dry_bits
                    .checked_mul(2)
                    .and_then(|bits| bits.checked_add(written_rows)),
                "第 {k} 帧"
            );
            assert_eq!(
                (Some(&read.dry_bits), Some(&single_read.dry_bits)),
                (record.dry_bits.get(k), single_record.dry_bits.get(k)),
                "第 {k} 帧"
            );
        }
    }

    /// 锚点独占一路核心且增益固定，每行在 23 个带上取同一索引。改用较少的带数后，核心逐位相同，各行在所写带内
    /// 取同一索引，其余项为 50。
    #[test]
    fn fewer_bands_keep_the_exclusive_anchor_rows() {
        let (objects, mut inputs) = anchors();
        for input in &mut inputs {
            input.truncate(6144);
        }
        let dynamic = AjocConfig {
            downmix: AjocDownmix::Dynamic,
            ..CONFIG
        };
        let (full, _) = encode_with(dynamic, &objects, &inputs, 6144);
        for bands in [12, 7, 1] {
            let selected = AjocBands::new(bands).expect("表 78 的带数");
            let config = AjocConfig {
                parameters: AjocParameterCoding {
                    bands: selected.into(),
                    ..AjocParameterCoding::DENSE
                },
                ..dynamic
            };
            let (coarse, record) = encode_with(config, &objects, &inputs, 6144);
            assert_eq!(record.bands, selected);
            assert_eq!(coarse.len(), full.len());
            for (k, (full_frame, frame)) in full.iter().zip(&coarse).enumerate() {
                let (full_core, full_read) = read_simple_frame(full_frame, 5);
                let (core, read) = read_simple_frame(frame, 5);
                assert_eq!(core, full_core, "{bands} 带第 {k} 帧的核心");
                assert!(
                    read.bands_codes
                        .iter()
                        .flatten()
                        .all(|&code| code == selected.code())
                );
                for (full_row, row) in full_read.rows.iter().zip(&read.rows) {
                    for (full_values, values) in full_row.iter().zip(row) {
                        let value = *full_values.first().expect("首带");
                        assert!(full_values.iter().all(|&q| q == value), "第 {k} 帧");
                        let (written, unused) = values.split_at(bands);
                        assert!(written.iter().all(|&q| q == value), "{bands} 带第 {k} 帧");
                        assert!(unused.iter().all(|&q| q == FINE_DRY_ZERO));
                    }
                }
            }
        }
    }

    /// 粗量化只改 dry 的取级（ADR-0013 第 2 条）：固定量化下核心与核心 OAMD 逐位相同。锚点独占一路核心，其系数是
    /// 增益倒数除以 1 + λ，粗量化取表 29 的最近级：细量化最近级为偶数时相同，为奇数时取相邻的偶数级。读回的
    /// `ajoc_quant_select` 都为 1，记录的 dry 位数等于读出的位数，且少于细量化。
    #[test]
    fn coarse_quantization_rounds_the_anchor_coefficients() {
        let (mut objects, mut inputs) = anchors();
        for (object, gain_db) in objects.iter_mut().zip([0.0, 6.0, -1.0, 3.0, -4.0]) {
            object.gain_db = Timeline::fixed(gain_db);
        }
        for input in &mut inputs {
            input.truncate(6144);
        }
        let fine = AjocConfig {
            downmix: AjocDownmix::Dynamic,
            ..CONFIG
        };
        let config = AjocConfig {
            parameters: AjocParameterCoding {
                quantization: AjocQuantization::Coarse,
                ..AjocParameterCoding::DENSE
            },
            ..fine
        };
        let (fine_frames, fine_record) = encode_with(fine, &objects, &inputs, 6144);
        let (frames, record) = encode_with(config, &objects, &inputs, 6144);
        assert_eq!(record.parameters, config.parameters);
        assert_eq!(frames.len(), fine_frames.len());
        let mut moved = 0_usize;
        for (k, (fine_frame, frame)) in fine_frames.iter().zip(&frames).enumerate() {
            let (fine_core, fine_read) = read_simple_frame(fine_frame, 5);
            let (core, read) = read_simple_frame(frame, 5);
            assert_eq!(core, fine_core, "第 {k} 帧的核心与核心 OAMD");
            assert!(
                read.quantizations
                    .iter()
                    .all(|&q| q == Some(AjocQuantization::Coarse))
            );
            for (row, fine_row) in read.rows.iter().zip(&fine_read.rows) {
                for (&q, &f) in row.iter().flatten().zip(fine_row.iter().flatten()) {
                    let expected = if f.is_multiple_of(2) {
                        vec![f]
                    } else {
                        vec![f - 1, f + 1]
                    };
                    assert!(expected.contains(&q), "第 {k} 帧：细量化 {f}，粗量化 {q}");
                    moved += usize::from(q != f);
                }
            }
            assert_eq!(read.dry_bits, *record.dry_bits.get(k).expect("逐帧记录"));
        }
        assert!(moved > 0);
        let total = |bits: &[usize]| bits.iter().sum::<usize>();
        assert!(total(&record.dry_bits) < total(&fine_record.dry_bits));
    }

    /// 恒定码率下，每帧的缺席与否只由本帧与上一正式帧的 dry 行决定，试写候选不改变跨帧状态（ADR-0012 第 6 条）。
    #[test]
    fn constant_rate_judges_absence_from_the_committed_frames() {
        let (objects, inputs) = anchors_with_a_silent_object();
        let coding = AjocParameterCoding {
            bands: AjocBands::new(7).expect("表 78 的带数").into(),
            sparse: true,
            absent_objects: true,
            quantization: AjocQuantization::Fine,
            data_points: AjocDataPoints::One,
            decorrelators: 0,
            reduce_bands: false,
            smoothing: 0,
        };
        let config = AjocConfig {
            downmix: AjocDownmix::Dynamic,
            rate: RateControl::Constant(ConstantBitRate::new(128_000).expect("码率合法")),
            parameters: coding,
            ..CONFIG
        };
        let (frames, record) = encode_with(config, &objects, &inputs, 6144);
        assert_eq!(frames.len(), 5);
        let mut previous = vec![false; 6];
        for (k, frame) in frames.iter().enumerate() {
            let (_, read) = read_simple_frame(frame, 6);
            let silent: Vec<bool> = read
                .rows
                .iter()
                .map(|row| row.iter().flatten().all(|&q| q == FINE_DRY_ZERO))
                .collect();
            let present: Vec<bool> = silent
                .iter()
                .zip(&previous)
                .map(|(&now, &before)| !(now && before))
                .collect();
            assert_eq!(read.present, present, "第 {k} 帧");
            assert!(read.bands_codes.iter().flatten().all(|&code| code == 4));
            assert_eq!(read.dry_bits, *record.dry_bits.get(k).expect("逐帧记录"));
            previous = silent;
        }
    }

    /// 两个对象共享前方两路核心。首帧的弱对象在偏移 0 有非零系数，在预算选中的候选中全零。
    /// 下一帧的存在位能区分保存的是哪个候选。
    #[test]
    fn rejected_candidate_cannot_keep_a_shared_weak_object_present() {
        let position = RoomPosition {
            x: -15.0 / 31.0,
            ..LEFT_FRONT
        };
        let objects = [fixed(position, 0.0), fixed(position, 0.0)];
        let strong = pcm(4096, 42, 0.0);
        let weak = strong.iter().map(|&v| v * 0.08).collect();
        let inputs = [weak, strong];
        let fixed = AjocConfig {
            downmix: AjocDownmix::Dynamic,
            parameters: AjocParameterCoding {
                bands: AjocBands::new(1).unwrap().into(),
                absent_objects: true,
                ..AjocParameterCoding::DENSE
            },
            ..CONFIG
        };
        let (unconstrained, _) = encode_with(fixed, &objects, &inputs, 4096);
        let cbr = AjocConfig {
            rate: RateControl::Constant(ConstantBitRate::new(48_000).unwrap()),
            ..fixed
        };
        let (selected, record) = encode_with(cbr, &objects, &inputs, 4096);
        let (_, original) = read_simple_frame(unconstrained.first().unwrap(), 2);
        let (_, first) = read_simple_frame(selected.first().unwrap(), 2);
        let (_, second) = read_simple_frame(selected.get(1).unwrap(), 2);
        assert!(record.constant_rate.first().unwrap().scale_factor_offset > 0);
        assert!(!is_silent(original.rows.first().unwrap()));
        assert_eq!(first.present, [true, true]);
        assert!(is_silent(first.rows.first().unwrap()));
        assert_eq!(second.present, [false, true]);
    }

    /// 动态核心、上限 160、稠密且全对象存在，在 `bit_rate` 的恒定码率下请求自动选带。
    fn automatic(bit_rate: u32) -> AjocConfig {
        AjocConfig {
            downmix: AjocDownmix::Dynamic,
            rate: RateControl::Constant(ConstantBitRate::new(bit_rate).expect("码率合法")),
            parameters: AjocParameterCoding {
                bands: AjocBandSelection::Automatic,
                ..AjocParameterCoding::DENSE
            },
            ..CONFIG
        }
    }

    /// 按 ADR-0012 第 2 条逐项匹配自动档，覆盖相邻码率、配置交叉和跨帧日程边界。
    #[test]
    fn automatic_bands_cover_only_the_accepted_tiers() {
        let seven = AjocBands::new(7).expect("表 78 的带数");
        for aspx in [false, true] {
            let tier = AjocConfig {
                aspx,
                ..automatic(128_000)
            };
            assert_eq!(written_bands(&tier, MAX_AJOC_OBJECTS), Ok(seven));
            let other_rates = [
                127_999, 128_001, 96_000, 192_000, 256_000, 768_000, 1_500_000,
            ]
            .map(|bit_rate| AjocConfig {
                rate: automatic(bit_rate).rate,
                ..tier
            });
            let other_settings = [
                AjocConfig { lfe: true, ..tier },
                AjocConfig {
                    allocation: CoreAllocation::RefineWithFill,
                    ..tier
                },
                AjocConfig {
                    scale_factor: 159,
                    ..tier
                },
                AjocConfig {
                    scale_factor: 161,
                    ..tier
                },
                AjocConfig {
                    scale_factor: 136,
                    ..tier
                },
                AjocConfig {
                    parameters: AjocParameterCoding {
                        absent_objects: true,
                        ..tier.parameters
                    },
                    ..tier
                },
                AjocConfig {
                    parameters: AjocParameterCoding {
                        quantization: AjocQuantization::Coarse,
                        ..tier.parameters
                    },
                    ..tier
                },
                AjocConfig {
                    parameters: AjocParameterCoding {
                        data_points: AjocDataPoints::Two,
                        ..tier.parameters
                    },
                    ..tier
                },
                AjocConfig {
                    parameters: AjocParameterCoding {
                        decorrelators: 1,
                        ..tier.parameters
                    },
                    ..tier
                },
                AjocConfig {
                    parameters: AjocParameterCoding {
                        reduce_bands: true,
                        ..tier.parameters
                    },
                    ..tier
                },
                AjocConfig {
                    parameters: AjocParameterCoding {
                        smoothing: 1,
                        ..tier.parameters
                    },
                    ..tier
                },
            ];
            for config in other_rates.iter().chain(&other_settings) {
                assert_eq!(
                    written_bands(config, MAX_AJOC_OBJECTS),
                    Ok(AjocBands::FULL),
                    "{config:?}"
                );
            }
            let sparse = AjocParameterCoding {
                sparse: true,
                ..tier.parameters
            };
            for lfe in [false, true] {
                let config = AjocConfig {
                    lfe,
                    parameters: sparse,
                    ..tier
                };
                let expected = if aspx != lfe { seven } else { AjocBands::FULL };
                assert_eq!(written_bands(&config, MAX_AJOC_OBJECTS), Ok(expected));
                let config = AjocConfig {
                    aspx,
                    lfe,
                    ..automatic(192_000)
                };
                let expected = if aspx && lfe { seven } else { AjocBands::FULL };
                assert_eq!(written_bands(&config, MAX_AJOC_OBJECTS), Ok(expected));
                for rate in [191_999, 192_001] {
                    assert_eq!(
                        written_bands(
                            &AjocConfig {
                                rate: automatic(rate).rate,
                                ..config
                            },
                            MAX_AJOC_OBJECTS
                        ),
                        Ok(AjocBands::FULL)
                    );
                }
            }
            for (interval, time_differential, oamd_reuse, expected) in [
                (24, true, true, seven),
                (23, true, true, AjocBands::FULL),
                (25, true, true, AjocBands::FULL),
                (24, false, true, AjocBands::FULL),
                (24, true, false, AjocBands::FULL),
            ] {
                let dependency = FrameDependency {
                    iframe_interval: NonZeroU32::new(interval).unwrap(),
                    time_differential,
                    oamd_reuse,
                };
                assert_eq!(
                    written_bands(&AjocConfig { dependency, ..tier }, MAX_AJOC_OBJECTS),
                    Ok(expected)
                );
            }
            for count in AJOC_NUM_BANDS {
                let bands = AjocBands::new(count).expect("表 78 的带数");
                let fixed = AjocParameterCoding {
                    bands: bands.into(),
                    ..AjocParameterCoding::DENSE
                };
                for rate in [tier.rate, RateControl::Fixed] {
                    let config = AjocConfig {
                        rate,
                        parameters: fixed,
                        ..tier
                    };
                    assert_eq!(written_bands(&config, MAX_AJOC_OBJECTS), Ok(bands));
                }
            }
            let fixed_rate = AjocConfig {
                rate: RateControl::Fixed,
                ..tier
            };
            assert_eq!(
                written_bands(&fixed_rate, MAX_AJOC_OBJECTS),
                Err(Error::AutomaticBandsNeedConstantRate)
            );
            assert_eq!(
                FiveChannelAjocEncoder::new(fixed_rate, &[fixed(LEFT_FRONT, 0.0)]).map(|_| ()),
                Err(Error::AutomaticBandsNeedConstantRate)
            );
        }
        for rate in [automatic(128_000).rate, RateControl::Fixed] {
            let config = AjocConfig {
                downmix: AjocDownmix::Static,
                rate,
                ..automatic(128_000)
            };
            assert_eq!(
                FiveChannelAjocEncoder::new(config, &[fixed(LEFT_FRONT, 0.0)]).map(|_| ()),
                Err(Error::ParameterCodingNeedsDynamicCore)
            );
        }
    }

    /// 编码器按实际对象数匹配档位：15 个对象取登记的 7 带，16 个起回退 23 带（ADR-0018 第 4 条）。
    #[test]
    fn automatic_bands_count_the_objects() {
        let (objects, _) = pink_objects_twenty();
        for (count, bands) in [(15, 7), (16, 23), (20, 23)] {
            let encoder = FiveChannelAjocEncoder::new(
                automatic(128_000),
                objects.get(..count).expect("对象数"),
            )
            .expect("配置合法");
            let (frames, record) = encoder.finish().expect("空输入");
            assert!(frames.is_empty());
            assert_eq!(
                record.bands,
                AjocBands::new(bands).expect("表 78 的带数"),
                "{count} 个对象"
            );
        }
    }

    /// 登记的档位都是少于 23 的表 78 带数，每种配置只登记一次。23 带是回退值，自动选带写 23 带即没有覆盖该配置的
    /// 档位，`macinencode ajoc` 的摘要据此区分。
    #[test]
    fn accepted_tiers_register_fewer_bands_once_per_configuration() {
        let key = |tier: &AcceptedBands| {
            (
                tier.bit_rate,
                tier.allocation,
                tier.aspx,
                tier.lfe,
                tier.scale_factor,
                tier.sparse,
                tier.absent_objects,
                tier.quantization,
                tier.data_points,
                tier.dependency,
            )
        };
        for (k, tier) in ACCEPTED_BANDS.iter().enumerate() {
            let bands = AjocBands::new(tier.bands).expect("表 78 的带数");
            assert!(bands.count() < AjocBands::FULL.count());
            for (j, other) in ACCEPTED_BANDS.iter().enumerate() {
                assert!(j == k || key(tier) != key(other), "第 {k}、{j} 档配置相同");
            }
        }
    }

    /// 恰好落在档位 `tier` 上、请求自动选带的编码设置。
    fn tier_config(tier: &AcceptedBands) -> AjocConfig {
        let base = automatic(tier.bit_rate);
        AjocConfig {
            aspx: tier.aspx,
            lfe: tier.lfe,
            scale_factor: tier.scale_factor,
            allocation: tier.allocation,
            parameters: AjocParameterCoding {
                sparse: tier.sparse,
                absent_objects: tier.absent_objects,
                quantization: tier.quantization,
                data_points: tier.data_points,
                decorrelators: tier.decorrelators,
                reduce_bands: tier.reduce_bands,
                smoothing: tier.smoothing,
                ..base.parameters
            },
            dependency: tier.dependency,
            ..base
        }
    }

    /// 各档位只覆盖验收过的 1–15 个对象，16–20 个对象回退 23 带；`md_compat` 不改变音频和参数，不参与匹配
    /// （ADR-0018 第 4 条）。
    #[test]
    fn automatic_bands_cover_at_most_fifteen_objects() {
        for tier in &ACCEPTED_BANDS {
            let config = tier_config(tier);
            let bands = AjocBands::new(tier.bands).expect("表 78 的带数");
            for objects in 1..=AjocDownmix::Dynamic.max_objects() {
                let expected = if objects <= MAX_AJOC_OBJECTS {
                    bands
                } else {
                    AjocBands::FULL
                };
                for md_compat in [
                    MdCompat::Minimum,
                    MdCompat::Level(3),
                    MdCompat::Level(4),
                    MdCompat::Level(7),
                ] {
                    assert_eq!(
                        written_bands(
                            &AjocConfig {
                                md_compat,
                                ..config
                            },
                            objects
                        ),
                        Ok(expected),
                        "{tier:?}，{objects} 个对象"
                    );
                }
            }
        }
    }

    /// 登记的档位都按统一偏移验收，余量细化时各档位、各对象数都回退 23 带（ADR-0019 第 3 条）。
    #[test]
    fn refinement_falls_back_to_full_bands() {
        for tier in &ACCEPTED_BANDS {
            assert_eq!(tier.allocation, CoreAllocation::Uniform, "{tier:?}");
            let refined = AjocConfig {
                allocation: CoreAllocation::RefineWithFill,
                ..tier_config(tier)
            };
            for objects in 1..=AjocDownmix::Dynamic.max_objects() {
                assert_eq!(
                    written_bands(&refined, objects),
                    Ok(AjocBands::FULL),
                    "{tier:?}，{objects} 个对象"
                );
            }
        }
    }

    /// 自动选带与显式写法逐字节相同：登记档位等于显式 7 带，码率、LFE、比例因子上限、稀疏或缺席开关、粗量化不在
    /// 档位内时等于显式 23 带。记录给出实际带数，SIMPLE 各帧读回的 `ajoc_num_bands_code` 与之相同（ADR-0012 第 7 条，
    /// ADR-0013 第 3 条）。
    #[test]
    fn automatic_bands_match_the_explicit_encodings() {
        let (objects, mut inputs) = anchors();
        for input in &mut inputs {
            input.truncate(6144);
        }
        let mut with_lfe = inputs.clone();
        with_lfe.push(lfe_60_hz().get(..6144).expect("LFE 输入").to_vec());
        let seven = AjocBands::new(7).expect("表 78 的带数");
        let tier = automatic(128_000);
        let cases = [
            (tier, seven),
            (AjocConfig { aspx: true, ..tier }, seven),
            (automatic(256_000), AjocBands::FULL),
            (AjocConfig { lfe: true, ..tier }, AjocBands::FULL),
            (
                AjocConfig {
                    scale_factor: 136,
                    ..tier
                },
                AjocBands::FULL,
            ),
            (
                AjocConfig {
                    parameters: AjocParameterCoding {
                        sparse: true,
                        ..tier.parameters
                    },
                    ..tier
                },
                AjocBands::FULL,
            ),
            (
                AjocConfig {
                    parameters: AjocParameterCoding {
                        absent_objects: true,
                        ..tier.parameters
                    },
                    ..tier
                },
                AjocBands::FULL,
            ),
            (
                AjocConfig {
                    parameters: AjocParameterCoding {
                        quantization: AjocQuantization::Coarse,
                        ..tier.parameters
                    },
                    ..tier
                },
                AjocBands::FULL,
            ),
        ];
        for (config, bands) in cases {
            let inputs = if config.lfe { &with_lfe } else { &inputs };
            let explicit = AjocConfig {
                parameters: AjocParameterCoding {
                    bands: bands.into(),
                    ..config.parameters
                },
                ..config
            };
            let (frames, record) = encode_with(config, &objects, inputs, 6144);
            let (reference, reference_record) = encode_with(explicit, &objects, inputs, 6144);
            assert_eq!(frames, reference, "{config:?}");
            assert_eq!(
                (record.parameters, record.bands),
                (config.parameters, bands)
            );
            assert_eq!(record.dry_bits, reference_record.dry_bits);
            assert_eq!(record.constant_rate, reference_record.constant_rate);
            if !config.aspx && !config.lfe {
                for frame in &frames {
                    let (_, read) = read_simple_frame(frame, objects.len());
                    assert!(
                        read.bands_codes
                            .iter()
                            .flatten()
                            .all(|&code| code == bands.code())
                    );
                }
            }
        }
    }

    /// ADR-0012 的独立读端与验收：按 `TS103190-2:v1.3.1:6.2.3.4`、`TS103190-2:v1.3.1:6.2.5`、
    /// `TS103190-2:v1.3.1:6.2.8` 的语法读动态核心的整帧，展开 OAMD 的复用、省块和 dry 的时间差分。
    /// 读端只与编码器共用 ASF、A-JOC 和 A-SPX 码表，不调用写帧器。
    mod linked {
        use super::*;
        use crate::ajoc::AjocMatrix;
        use crate::asf::tests::{
            Decoded, Reader, decode_lfe_mono_data, decode_mono_data, decode_two_channel_data,
            read_codeword,
        };
        use crate::aspx::{ASPX_HCB_ENV_LEVEL_15_F0, ASPX_HCB_NOISE_LEVEL_F0};
        use crate::frame::tests::ajoc_parameters::{
            MissingPrevious, ReadAjoc, ReadPrevious, read_ajoc_parameters,
        };
        use crate::oamd::{ObjectGain, ObjectProperties};

        /// 读端在帧间保留的状态，冷启时为空（ADR-0012 第 4、5 条）。
        #[derive(Debug, Clone, Default, PartialEq)]
        struct ReadState {
            /// 上一帧还原的 dry 索引，缺席对象为 `None`。
            dry: Option<Vec<Option<AjocDryRow>>>,
            /// 同上，wet 索引。没有去相关器的流始终为 `None`（ADR-0015 第 3 条）。
            wet: Option<Vec<Option<AjocWetRow>>>,
            /// 上一帧各对象的 `ajoc_num_bands_code`，`dry` 的行按此带数给出（ADR-0016 第 3 条）。
            bands: Option<Vec<Option<u8>>>,
            /// 两份 OAMD 各全带对象上一个有效块的属性。
            core: Option<Vec<ObjectProperties>>,
            upmix: Option<Vec<ObjectProperties>>,
        }

        /// 一份 OAMD 的定时和展开复用后的各块。
        #[derive(Debug, Clone, PartialEq, Eq)]
        struct ReadOamd {
            sample_offset: u8,
            /// 每块的 `block_offset_factor`、`ramp_duration` 和各全带对象的属性。
            blocks: Vec<(u8, u16, Vec<ObjectProperties>)>,
            /// 写 1 的复用标志数，含 LFE。
            reused: usize,
        }

        /// 动态核心一帧读出的内容。
        #[derive(Debug, Clone, PartialEq)]
        struct ReadFrame {
            independent: bool,
            lfe: Option<Decoded>,
            /// 依次为 Ls、Rs、L、R、C，即写出的顺序。
            core: Vec<Decoded>,
            /// A-SPX 各声道的信号与噪声码字序号，顺序同 `core`。
            aspx: Option<Vec<(usize, usize)>>,
            core_oamd: ReadOamd,
            ajoc: ReadAjoc,
            upmix_oamd: ReadOamd,
        }

        /// 读出的各数据点，与编码器选定的 [`FrameDry`] 同形。没有去相关器时 wet 为空。
        fn read_dry(ajoc: &ReadAjoc) -> FrameDry {
            FrameDry {
                points: core::iter::once(ajoc.rows.clone())
                    .chain(ajoc.second.as_ref().map(|second| second.rows.clone()))
                    .collect(),
                wet: if ajoc.decorrelators.is_empty() {
                    Vec::new()
                } else {
                    core::iter::once(ajoc.wet_rows.clone())
                        .chain(ajoc.second.as_ref().map(|second| second.wet_rows.clone()))
                        .collect()
                },
            }
        }

        /// 读端缺少的前值。
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        enum Missing {
            Dry(MissingPrevious),
            /// 依赖帧的核心 OAMD 复用或省去全部块，读端却没有前一块。
            CoreOamd,
            /// 同上，上混 OAMD。
            UpmixOamd,
        }

        /// 按 TS103190-2:v1.3.1:6.2.1.1、6.2.1.3、6.2.1.6、6.2.1.9 读取动态 A-JOC 的两子流 TOC。
        /// presentation 独立时，全局标志须等于音频子流自己的 ndot。`md_compat` 须为表 55 中能标示 `objects` 个全带对象的
        /// 最低等级：至多 15 个为 1，16、17 个为 3，更多为 7（ADR-0018 第 3 条）。返回音频标志、LFE 和 audio_data。
        fn read_audio_payload(frame: &[u8], objects: usize) -> (bool, bool, &[u8]) {
            let mut toc = Reader::new(frame);
            assert_eq!(toc.bits(2), 2, "bitstream_version");
            toc.bits(10); // sequence_counter
            let constant_rate = toc.bits(1) == 1;
            if constant_rate {
                assert_eq!(toc.bits(3), 0, "wait_frames");
            }
            assert_eq!(toc.bits(5), 0b1_1101, "48 kHz，帧率索引 13");
            let global = toc.bits(1) == 1;
            assert_eq!(
                toc.bits(3),
                0b100,
                "单 presentation，无 payload_base、program_id"
            );
            assert_eq!(toc.bits(3), 0b110, "单组、presentation 版本 1");
            let md_compat = match objects {
                1..=15 => 1,
                16 | 17 => 3,
                _ => 7,
            };
            assert_eq!(toc.bits(3), md_compat, "md_compat");
            assert_eq!(toc.bits(1), 0, "无 presentation_id");
            assert_eq!(toc.bits(18), 1 << 10, "emdf_info");
            assert_eq!(
                toc.bits(7),
                0,
                "组索引 0，没有过滤、虚拟化、附加 EMDF 和 alternative"
            );
            assert_eq!(
                toc.bits(3),
                0b101,
                "b_pres_ndot = 1，presentation 子流索引 1"
            );
            assert_eq!(toc.bits(6), 0b101001, "单 A-JOC 音频子流");
            let has_lfe = toc.bits(1) == 1;
            assert_eq!(toc.bits(6), 0b001001, "动态五点核心，全部为动态对象");
            assert_eq!(toc.bits(4), 0b1100, "OAMD 公共数据");
            // n_fullband_upmix_signals_minus1，加 1 后为 16 时另读 variable_bits(3)。
            let mut upmix = toc.size(4).checked_add(1).expect("不溢出");
            if upmix == 16 {
                let extension = usize::try_from(toc.variable_bits(3)).expect("扩展值");
                upmix = upmix.checked_add(extension).expect("不溢出");
            }
            assert_eq!(upmix, objects, "上混对象数");
            assert_eq!(toc.bits(3), 0b100, "动态对象，无采样率乘数与码率信息");
            let audio_ndot = toc.bits(1) == 1;
            assert_eq!(audio_ndot, global, "b_audio_ndot 与 b_iframe_global 不一致");
            assert_eq!(toc.bits(3), 0, "音频子流索引 0，无 content_type");
            assert_eq!(toc.bits(2), 2, "子流数");
            let [audio_bytes, presentation_bytes] = std::array::from_fn(|_| {
                let extended = toc.bits(1) == 1;
                let low = toc.size(10);
                let high = if extended { toc.variable_bits(2) } else { 0 };
                usize::try_from(high)
                    .ok()
                    .and_then(|n| n.checked_mul(1024))
                    .and_then(|n| n.checked_add(low))
                    .expect("子流长度")
            });
            toc.align();
            let payload = frame.get(toc.byte_position()..).expect("已对齐的 TOC");
            let (audio, rest) = payload.split_at_checked(audio_bytes).expect("音频子流边界");
            let (presentation, fill) = rest
                .split_at_checked(presentation_bytes)
                .expect("presentation 子流边界");
            assert_eq!(presentation, [0x7c, 0x04, 0x00], "动态核心的 presentation");
            assert!(fill.is_empty() || (constant_rate && fill.iter().all(|&byte| byte == 0)));
            let (header, body) = audio.split_first_chunk::<2>().expect("audio_size");
            let size = u16::from_be_bytes(*header);
            assert_eq!(size & 1, 0, "audio_size 无扩展位");
            let (data, metadata) = body
                .split_at_checked(usize::from(size >> 1))
                .expect("audio_data 边界");
            assert_eq!(metadata, [0x00, 0x20], "音频 metadata");
            (audio_ndot, has_lfe, data)
        }

        /// 读一帧并更新 `state`；缺少前值时返回错误，`state` 不变。
        fn read_frame(
            frame: &[u8],
            objects: usize,
            state: &mut ReadState,
        ) -> core::result::Result<ReadFrame, Missing> {
            let (iframe, has_lfe, audio) = read_audio_payload(frame, objects);
            let mut reader = Reader::new(audio);
            assert_eq!(reader.bits(1), 0, "b_some_signals_inactive");
            let aspx = reader.bits(1) == 1; // var_codec_mode
            if aspx {
                if iframe {
                    reader.bits(15); // aspx_config()
                }
                assert_eq!(
                    reader.bits(3),
                    0b100,
                    "companding_control(5)：同步、不压扩、不平均"
                );
            }
            let lfe = has_lfe.then(|| decode_lfe_mono_data(&mut reader));
            let (left_surround, right_surround) = decode_two_channel_data(&mut reader);
            assert_eq!(reader.bits(1), 0, "var_coding_config");
            let (left, right) = decode_two_channel_data(&mut reader);
            let centre = decode_mono_data(&mut reader);
            let aspx = aspx.then(|| {
                let mut envelopes = Vec::with_capacity(AJOC_CORE_CHANNELS);
                for pair in [true, true, false] {
                    read_aspx_element(&mut reader, iframe, pair, &mut envelopes);
                }
                envelopes
            });
            assert_eq!(reader.bits(1), 1, "b_dmx_timing");
            let core_oamd = read_oamd(
                &mut reader,
                iframe,
                AJOC_CORE_CHANNELS,
                has_lfe,
                state.core.as_deref(),
            )
            .ok_or(Missing::CoreOamd)?;
            assert_eq!(reader.bits(1), 0, "b_oamd_extension_present");
            let previous = state.dry.as_deref().map(|dry| ReadPrevious {
                dry,
                wet: state.wet.as_deref(),
                bands: state.bands.as_deref(),
            });
            let ajoc =
                read_ajoc_parameters(&mut reader, objects, previous).map_err(Missing::Dry)?;
            assert!(
                !iframe || ajoc.no_time_differential,
                "I 帧须独立建立 dry 前值"
            );
            // ajoc_dmx_de_data()：b_dmx_de_cfg = 1、不保留系数、de_max_gain = 0，没有对话对象。
            assert_eq!(reader.bits(4), 0b1000, "ajoc_dmx_de_data");
            for _ in 0..objects {
                assert_eq!(reader.bits(1), 0, "de_main_dlg_flag");
            }
            assert_eq!(reader.bits(1), 1, "b_umx_timing");
            let upmix_oamd = read_oamd(
                &mut reader,
                iframe,
                objects,
                has_lfe,
                state.upmix.as_deref(),
            )
            .ok_or(Missing::UpmixOamd)?;
            let tail = audio
                .len()
                .checked_mul(8)
                .and_then(|bits| bits.checked_sub(reader.tell()))
                .expect("读取不越界");
            assert!(tail < 8, "音频载荷只余对齐位");
            assert_eq!(
                reader.bits(u32::try_from(tail).expect("小于 8")),
                0,
                "对齐位"
            );
            state.dry = Some(
                ajoc.last_rows()
                    .iter()
                    .zip(&ajoc.present)
                    .map(|(row, &present)| present.then_some(*row))
                    .collect(),
            );
            state.bands = Some(ajoc.bands_codes.clone());
            if !ajoc.decorrelators.is_empty() {
                state.wet = Some(
                    ajoc.last_wet_rows()
                        .iter()
                        .zip(&ajoc.present)
                        .map(|(row, &present)| present.then_some(*row))
                        .collect(),
                );
            }
            for (oamd, kept) in [
                (&core_oamd, &mut state.core),
                (&upmix_oamd, &mut state.upmix),
            ] {
                if let Some((_, _, last)) = oamd.blocks.last() {
                    *kept = Some(last.clone());
                }
            }
            Ok(ReadFrame {
                independent: iframe,
                lfe,
                core: vec![left_surround, right_surround, left, right, centre],
                aspx,
                core_oamd,
                ajoc,
                upmix_oamd,
            })
        }

        /// `aspx_data_2ch()` 或 `aspx_data_1ch()`：FIXFIX 单包络、频率方向、不用 TNA 和交织，各写首组的 F0 码字
        /// （`TS103190-1:v1.4.1:4.2.12.2`、`TS103190-1:v1.4.1:4.2.12.3`）。
        fn read_aspx_element(
            reader: &mut Reader<'_>,
            iframe: bool,
            pair: bool,
            out: &mut Vec<(usize, usize)>,
        ) {
            if iframe {
                assert_eq!(reader.bits(3), 7, "aspx_xover_subband_offset");
            }
            // 两声道元素另有 aspx_balance 与第二个 aspx_framing，aspx_delta_dir、aspx_tna_mode 和 aspx_ah 逐声道写。
            let (channels, flags) = if pair {
                (2, 2 + 3 + 4 + 4 + 2 + 2)
            } else {
                (1, 2 + 2 + 2 + 1 + 2)
            };
            assert_eq!(
                reader.bits(flags),
                0,
                "FIXFIX 单包络、频率方向，不用 TNA、AH 和交织"
            );
            let signals: Vec<_> = (0..channels)
                .map(|_| read_codeword(reader, &ASPX_HCB_ENV_LEVEL_15_F0))
                .collect();
            for signal in signals {
                out.push((signal, read_codeword(reader, &ASPX_HCB_NOISE_LEVEL_F0)));
            }
        }

        /// `oamd_timing_data()` 与 `oamd_dyndata_single(objects + b_lfe, …)`。复用或省块却没有前一块时返回 `None`。
        fn read_oamd(
            reader: &mut Reader<'_>,
            iframe: bool,
            objects: usize,
            lfe: bool,
            previous: Option<&[ObjectProperties]>,
        ) -> Option<ReadOamd> {
            // oa_sample_offset_type 与 oa_sample_offset_code（表 92、93）。
            let sample_offset = match (reader.bits(1), reader.bits(0)) {
                (0, _) => 0,
                _ if reader.bits(1) == 1 => u8::try_from(reader.bits(5)).expect("5 位"),
                _ if reader.bits(1) == 0 => 16,
                _ if reader.bits(1) == 0 => 8,
                _ => 24,
            };
            let count = usize::try_from(reader.bits(3)).expect("3 位");
            assert!(count > 0 || !iframe, "I 帧至少一块");
            if count == 0 {
                previous?;
            }
            let mut timing = Vec::with_capacity(count);
            for _ in 0..count {
                let factor = u8::try_from(reader.bits(6)).expect("6 位");
                let ramp = match reader.bits(2) {
                    0 => 0,
                    1 => 512,
                    2 => 1536,
                    _ => {
                        assert_eq!(reader.bits(1), 0, "b_use_ramp_table");
                        u16::try_from(reader.bits(11)).expect("11 位")
                    }
                };
                timing.push((factor, ramp));
            }
            let mut reused = 0_usize;
            if lfe {
                for block in 0..count {
                    let no_delta = iframe && block == 0;
                    assert_eq!(reader.bits(1), 0, "b_object_not_active");
                    if !no_delta && reader.bits(1) == 1 {
                        if block == 0 {
                            previous?;
                        }
                        reused = reused.checked_add(1).expect("不溢出");
                    } else {
                        assert_eq!(reader.bits(1), 1, "LFE 的缺省基本信息");
                    }
                    assert_eq!(reader.bits(13), 0x1080, "一字节附加表，关闭 trim");
                }
            }
            let mut blocks: Vec<Vec<ObjectProperties>> = vec![Vec::with_capacity(objects); count];
            for object in 0..objects {
                let mut before = previous.and_then(|previous| previous.get(object).copied());
                for (block, properties) in blocks.iter_mut().enumerate() {
                    let no_delta = iframe && block == 0;
                    assert_eq!(reader.bits(1), 0, "b_object_not_active");
                    let gain = if !no_delta && reader.bits(1) == 1 {
                        reused = reused.checked_add(1).expect("不溢出");
                        before?.gain
                    } else {
                        read_gain(reader)
                    };
                    let position = if !no_delta && reader.bits(1) == 1 {
                        reused = reused.checked_add(1).expect("不溢出");
                        before?.position
                    } else {
                        if !no_delta {
                            assert_eq!(reader.bits(2), 0, "部分复用与差分位置都为 0");
                        }
                        let x = u8::try_from(reader.bits(6)).expect("6 位");
                        let y = u8::try_from(reader.bits(6)).expect("6 位");
                        let positive = reader.bits(1) == 1;
                        let z = i8::try_from(reader.bits(4)).expect("4 位");
                        assert_eq!(reader.bits(2), 3, "缺省区域和其他渲染属性");
                        let z = if positive { Some(z) } else { z.checked_neg() };
                        ObjectPosition::new(x, y, z.expect("4 位")).expect("码值在范围内")
                    };
                    assert_eq!(reader.bits(13), 0x1080, "一字节附加表，关闭 trim");
                    let current = ObjectProperties { gain, position };
                    properties.push(current);
                    before = Some(current);
                }
            }
            Some(ReadOamd {
                sample_offset,
                blocks: timing
                    .into_iter()
                    .zip(blocks)
                    .map(|((factor, ramp), objects)| (factor, ramp, objects))
                    .collect(),
                reused,
            })
        }

        /// `object_basic_info()`：缺省 0 dB、整数 dB 或静音，优先级缺省（表 100–102）。
        fn read_gain(reader: &mut Reader<'_>) -> ObjectGain {
            if reader.bits(1) == 1 {
                return ObjectGain::UNITY; // b_default_basic_info_md
            }
            assert_eq!(reader.bits(1), 0, "basic_info_md：非缺省增益、缺省优先级");
            if reader.bits(1) == 1 {
                assert_eq!(reader.bits(1), 0, "object_gain_code = 0b10：静音");
                return ObjectGain::SILENT;
            }
            // 表 102：0…14 表示 15 − v dB，15…63 表示 14 − v dB。
            let value = i8::try_from(reader.bits(6)).expect("6 位");
            let db = if value <= 14 {
                15_i8.checked_sub(value)
            } else {
                14_i8.checked_sub(value)
            };
            ObjectGain::from_db(db.expect("−49 到 +15")).expect("范围内")
        }

        fn dependency(interval: u32, time_differential: bool, oamd_reuse: bool) -> FrameDependency {
            FrameDependency {
                iframe_interval: NonZeroU32::new(interval).expect("正整数"),
                time_differential,
                oamd_reuse,
            }
        }

        /// 独立 LFE 对照 event15 的前五个对象：五锚点的前 16384 个采样，对象 0 在采样 2081 跳到右前、8193 跳回左前，增益 0 dB。
        /// 第 2、5 帧的上混 OAMD 需要前值。
        fn event5(lfe: bool) -> (Vec<ObjectMetadata>, Vec<Vec<f32>>) {
            let (mut objects, mut inputs) = anchors();
            let jump = |sample, x| Event {
                sample,
                duration: 0,
                target: RoomPosition { x, ..LEFT_FRONT },
            };
            objects.first_mut().expect("五个对象").position.events =
                vec![jump(2081, 1.0), jump(8193, -1.0)];
            if lfe {
                inputs.push(lfe_60_hz());
            }
            for input in &mut inputs {
                input.truncate(16_384);
            }
            (objects, inputs)
        }

        fn encode_with_dry(
            config: AjocConfig,
            objects: &[ObjectMetadata],
            inputs: &[Vec<f32>],
        ) -> (Vec<Vec<u8>>, AjocRecord, CommittedDry) {
            let mut encoder = FiveChannelAjocEncoder::new(config, objects).expect("配置合法");
            let pieces: Vec<&[f32]> = inputs.iter().map(Vec::as_slice).collect();
            let mut frames = encoder.push(&pieces).expect("应能编码");
            let (tail, record, dry) = encoder.finish_with_dry().expect("应能编码");
            frames.extend(tail);
            (frames, record, dry)
        }

        /// 固定量化和 CBR 分别从 TOC 的第 81、84 位读取 b_audio_ndot，翻转后应在解析载荷前检出。
        #[test]
        fn inconsistent_audio_entry_flags_are_detected() {
            let (objects, inputs) = event5(false);
            for (rate, bit) in [
                (RateControl::Fixed, 81_usize),
                (
                    RateControl::Constant(ConstantBitRate::new(128_000).expect("合法码率")),
                    84,
                ),
            ] {
                let config = AjocConfig {
                    downmix: AjocDownmix::Dynamic,
                    dependency: dependency(4, true, true),
                    rate,
                    ..CONFIG
                };
                let (frames, _) = encode_with(config, &objects, &inputs, 16_384);
                // 帧 0 为 I 帧，帧 2 为依赖帧，两种相反方向的误标都要检出。
                for index in [0, 2] {
                    let mut frame = frames.get(index).expect("存在的帧").clone();
                    read_audio_payload(&frame, 5);
                    *frame.get_mut(bit / 8).expect("TOC 标志") ^= 0x80 >> (bit % 8);
                    assert!(std::panic::catch_unwind(|| read_audio_payload(&frame, 5)).is_err());
                }
            }
        }

        #[test]
        fn programme_samples_locate_actual_iframes_across_edits_and_deferrals() {
            let (objects, inputs) = event5(false);
            let config = AjocConfig {
                downmix: AjocDownmix::Dynamic,
                dependency: dependency(2, true, true),
                ..CONFIG
            };
            let (_, mut record) = encode_with(config, &objects, &inputs, 16_384);
            assert_eq!(record.iframes, [0, 1, 3, 4, 6, 8]);
            let bounds = |at_or_before, at_or_after| {
                Some(IFrameBounds {
                    at_or_before,
                    at_or_after,
                })
            };
            let skipped = 2 * HOP - record.delay;
            let third = 3 * HOP - record.delay;
            assert_eq!(record.iframe_bounds(0), bounds(1, Some(3)));
            assert_eq!(record.iframe_bounds(skipped), bounds(1, Some(3)));
            assert_eq!(record.iframe_bounds(third - 1), bounds(1, Some(3)));
            assert_eq!(record.iframe_bounds(third), bounds(3, Some(3)));
            assert_eq!(record.iframe_bounds(third + 1), bounds(3, Some(4)));
            assert_eq!(
                record.iframe_bounds(record.input_samples - 1),
                bounds(8, None)
            );
            assert_eq!(record.iframe_bounds(record.input_samples), None);
            assert_eq!(record.iframe_bounds(u64::MAX), None);
            record.input_samples = 0;
            assert_eq!(record.iframe_bounds(0), None);

            // 媒体采样可以超过 u64，而对应的帧号仍能表示。
            let frame = 1_u64 << 53;
            record.delay = u64::MAX;
            record.input_samples = 3;
            record.iframes = vec![0, frame, u64::MAX];
            assert_eq!(record.iframe_bounds(1), bounds(frame, Some(frame)));
            assert_eq!(record.iframe_bounds(2), bounds(frame, Some(u64::MAX)));
        }

        /// 入口按候选日程请求，上混 OAMD 需要前值时顺延到下一帧，顺延期间的候选合并，之后仍按原帧号（ADR-0012 第 4 条）。
        /// N = 2 时第 2 帧的请求顺延到第 3 帧，第 4 帧照常设入口；N = 5 时第 5 帧的请求顺延到第 6 帧。
        /// TOC 的 `b_iframe_global` 与记录相同，MP4 照此写同步样本表。只改入口时其余写法与帧内参数相同。
        #[test]
        fn entries_follow_the_candidate_schedule() {
            let (objects, inputs) = event5(false);
            let dynamic = AjocConfig {
                downmix: AjocDownmix::Dynamic,
                ..CONFIG
            };
            let (plain, plain_record) = encode_with(dynamic, &objects, &inputs, 16_384);
            assert_eq!(plain_record.iframes, [0, 1, 3, 4, 6, 7, 8, 9]);
            assert_eq!(plain_record.dependency, FrameDependency::NONE);
            for (interval, expected) in [
                (1, vec![0, 1, 3, 4, 6, 7, 8, 9]),
                (2, vec![0, 1, 3, 4, 6, 8]),
                (3, vec![0, 1, 3, 6, 9]),
                (4, vec![0, 1, 4, 8]),
                (5, vec![0, 1, 6]),
                (u32::MAX, vec![0, 1]),
            ] {
                let config = AjocConfig {
                    dependency: dependency(interval, false, false),
                    ..dynamic
                };
                let (frames, record) = encode_with(config, &objects, &inputs, 16_384);
                assert_eq!(record.iframes, expected, "N = {interval}");
                assert_eq!(record.dependency, config.dependency);
                assert_eq!(frames.len(), plain.len());
                let mut state = ReadState::default();
                let mut plain_state = ReadState::default();
                for (k, (frame, plain_frame)) in frames.iter().zip(&plain).enumerate() {
                    let read = read_frame(frame, 5, &mut state).expect("不复用时逐帧可读");
                    let reference = read_frame(plain_frame, 5, &mut plain_state).expect("逐帧可读");
                    let k = u64::try_from(k).expect("帧号");
                    assert_eq!(
                        read.independent,
                        expected.contains(&k),
                        "N = {interval} 第 {k} 帧"
                    );
                    // 只改帧类型：核心、dry 和 OAMD 的内容都不变。
                    assert_eq!(
                        (read.core, read.ajoc.rows, read.upmix_oamd.blocks),
                        (
                            reference.core,
                            reference.ajoc.rows,
                            reference.upmix_oamd.blocks
                        )
                    );
                }
                assert_eq!(record.dry_bits, plain_record.dry_bits);
                let edit = crate::EditWindow {
                    delay: record.delay,
                    samples: record.input_samples,
                };
                crate::write_ajoc_mp4(
                    &frames,
                    edit,
                    AjocDownmix::Dynamic,
                    5,
                    false,
                    RateControl::Fixed,
                )
                .expect("同步样本按 TOC 写出");
            }
        }

        /// 第 1 帧从采样 1 跳变，须承接首帧的状态。即使片长不足 N，下一帧也应补上起播入口。
        #[test]
        fn startup_request_waits_for_absolute_metadata() {
            let (mut objects, inputs) = event5(false);
            objects
                .first_mut()
                .expect("五个对象")
                .position
                .events
                .first_mut()
                .expect("位置跳变")
                .sample = 1;
            let config = AjocConfig {
                downmix: AjocDownmix::Dynamic,
                dependency: dependency(24, true, true),
                ..CONFIG
            };
            let (frames, record) = encode_with(config, &objects, &inputs, 2048);
            assert_eq!(record.iframes, [0, 2]);
            let mut cold = ReadState::default();
            assert!(
                read_frame(frames.get(2).expect("第 2 帧"), 5, &mut cold)
                    .expect("从第二个入口冷启")
                    .independent
            );
        }

        /// 固定量化下，时间差分、OAMD 复用与入口间隔只改写法：两种核心、有无 LFE，独立读回的核心谱、A-SPX 包络、
        /// LFE、dry 索引与两份 OAMD 都与帧内参数写法相同。省去全部块的帧在对照流中恰是帧首以 R = 0 重发参照的一块。
        /// 记录的 dry 位数等于读出的位数，码流变短。
        #[test]
        fn linked_coding_changes_only_the_writing() {
            for (aspx, lfe) in [(false, false), (false, true), (true, false), (true, true)] {
                let (objects, inputs) = event5(lfe);
                let base = AjocConfig {
                    downmix: AjocDownmix::Dynamic,
                    aspx,
                    lfe,
                    ..CONFIG
                };
                let config = AjocConfig {
                    dependency: dependency(4, true, true),
                    ..base
                };
                let (plain, _) = encode_with(base, &objects, &inputs, 16_384);
                let (frames, record) = encode_with(config, &objects, &inputs, 16_384);
                assert_eq!(record.iframes, [0, 1, 4, 8]);
                let mut plain_state = ReadState::default();
                let mut state = ReadState::default();
                let (mut time_rows, mut reused, mut omitted) = (0, 0, 0);
                for (k, (plain_frame, frame)) in plain.iter().zip(&frames).enumerate() {
                    let label = format!("A-SPX {aspx}、LFE {lfe} 第 {k} 帧");
                    let reference = read_frame(plain_frame, 5, &mut plain_state).expect("逐帧可读");
                    let before = state.clone();
                    let read = read_frame(frame, 5, &mut state).expect("连续读");
                    assert_eq!(read.independent, [0, 1, 4, 8].contains(&k), "{label}");
                    assert_eq!(
                        (&read.lfe, &read.core, &read.aspx),
                        (&reference.lfe, &reference.core, &reference.aspx),
                        "{label}"
                    );
                    assert_eq!(read.ajoc.rows, reference.ajoc.rows, "{label}");
                    assert_eq!(read.ajoc.present, reference.ajoc.present, "{label}");
                    assert_eq!(read.ajoc.no_time_differential, read.independent, "{label}");
                    assert_eq!(Some(&read.ajoc.dry_bits), record.dry_bits.get(k), "{label}");
                    for (ours, theirs, earlier) in [
                        (&read.core_oamd, &reference.core_oamd, &before.core),
                        (&read.upmix_oamd, &reference.upmix_oamd, &before.upmix),
                    ] {
                        if ours.blocks.is_empty() {
                            assert!(!read.independent, "{label}");
                            let [(0, 0, resend)] = theirs.blocks.as_slice() else {
                                panic!("{label}：对照帧应只重发一块");
                            };
                            assert_eq!((theirs.sample_offset, Some(resend)), (0, earlier.as_ref()));
                            omitted += 1;
                        } else {
                            assert_eq!(
                                (ours.sample_offset, &ours.blocks),
                                (theirs.sample_offset, &theirs.blocks),
                                "{label}"
                            );
                        }
                    }
                    time_rows += read.ajoc.time_rows;
                    reused += read.core_oamd.reused + read.upmix_oamd.reused;
                }
                // 此用例相邻入口最多隔四帧，每个依赖帧都能省去核心更新；上混 OAMD 只在对象 0 跳变的第 2、5 帧写块。
                assert_eq!(omitted, 6 + 4, "A-SPX {aspx}、LFE {lfe}");
                assert!(time_rows > 0 && reused > 0, "A-SPX {aspx}、LFE {lfe}");
                let bytes = |frames: &[Vec<u8>]| frames.iter().map(Vec::len).sum::<usize>();
                assert!(bytes(&frames) < bytes(&plain));
            }
        }

        /// 从每个入口冷启的读端，到下一入口前读出的内容与连续读相同；非入口帧冷启时缺少前值（ADR-0012 第 7 条）。
        /// 恒定码率下每个候选都从上一正式帧的状态开始：连续读回的 dry 索引等于编码器逐帧选定的索引，帧长等于预算。
        #[test]
        fn every_entry_restarts_the_reader() {
            let (objects, inputs) = event5(true);
            let fixed_rate = AjocConfig {
                downmix: AjocDownmix::Dynamic,
                aspx: true,
                lfe: true,
                dependency: dependency(3, true, true),
                ..CONFIG
            };
            let constant = AjocConfig {
                aspx: false,
                rate: RateControl::Constant(ConstantBitRate::new(128_000).expect("码率合法")),
                ..fixed_rate
            };
            for config in [fixed_rate, constant] {
                let (frames, record, committed) = encode_with_dry(config, &objects, &inputs);
                assert_eq!(record.iframes, [0, 1, 3, 6, 9]);
                let mut state = ReadState::default();
                let continuous: Vec<_> = frames
                    .iter()
                    .map(|frame| read_frame(frame, 5, &mut state).expect("连续读"))
                    .collect();
                for (k, (read, rows)) in continuous.iter().zip(&committed).enumerate() {
                    assert_eq!(&read_dry(&read.ajoc), rows, "第 {k} 帧");
                }
                for (index, &entry) in record.iframes.iter().enumerate() {
                    let next = record
                        .iframes
                        .get(index.saturating_add(1))
                        .copied()
                        .unwrap_or(record.frames);
                    let mut cold = ReadState::default();
                    for k in entry..next {
                        let k = usize::try_from(k).expect("帧号");
                        let frame = frames.get(k).expect("帧");
                        let read = read_frame(frame, 5, &mut cold).expect("从入口可读");
                        assert_eq!(
                            Some(&read),
                            continuous.get(k),
                            "从第 {entry} 帧起的第 {k} 帧"
                        );
                    }
                }
                for (k, frame) in frames.iter().enumerate() {
                    let k = u64::try_from(k).expect("帧号");
                    if !record.iframes.contains(&k) {
                        let cold = read_frame(frame, 5, &mut ReadState::default());
                        assert_eq!(cold.map(|_| ()), Err(Missing::CoreOamd), "第 {k} 帧");
                    }
                }
                if let RateControl::Constant(rate) = config.rate {
                    assert!(
                        record
                            .constant_rate
                            .iter()
                            .any(|frame| frame.scale_factor_offset > 0)
                    );
                    for (k, frame) in frames.iter().enumerate() {
                        let k = u64::try_from(k).expect("帧号");
                        assert_eq!(Ok(frame.len()), rate.frame_bytes(k));
                    }
                }
            }
        }

        /// ADR-0018：16 和 20 个上混对象的动态核心流经独立读端逐帧可读，TOC 的扩展位和 `md_compat` 与语法表相符。
        /// 两个数据点、稀疏矩阵、平滑和跨帧写法同时开启，固定量化另写两路去相关器；连续读回的 dry 与 wet 索引等于编码器
        /// 逐帧选定的索引，从每个入口冷启的读端到下一入口前与连续读相同，恒定码率的帧长等于预算。恒定码率逐个偏移重估
        /// 参数，调试构建中写去相关器时耗时约为固定量化的五倍，所以这里不写；提高偏移的 20 对象粉噪码流见
        /// `the_dynamic_core_takes_up_to_twenty_objects`。
        #[test]
        fn twenty_objects_read_back_through_the_independent_reader() {
            let scene = sine_objects_twenty();
            let lfe_input = lfe_60_hz().get(..6144).expect("LFE 输入").to_vec();
            let base = AjocConfig {
                downmix: AjocDownmix::Dynamic,
                dependency: dependency(3, true, true),
                parameters: AjocParameterCoding {
                    sparse: true,
                    data_points: AjocDataPoints::Two,
                    decorrelators: 2,
                    smoothing: 3,
                    ..AjocParameterCoding::DENSE
                },
                ..CONFIG
            };
            let configs = [
                base,
                AjocConfig {
                    aspx: true,
                    lfe: true,
                    ..base
                },
                AjocConfig {
                    lfe: true,
                    rate: RateControl::Constant(ConstantBitRate::new(768_000).expect("码率合法")),
                    parameters: AjocParameterCoding {
                        decorrelators: 0,
                        ..base.parameters
                    },
                    ..base
                },
            ];
            // 16 个对象是扩展值为 0 的边界，只测第一种写法。
            let cases = core::iter::once((16, base)).chain(configs.map(|config| (20, config)));
            for (count, config) in cases {
                let (objects, mut inputs) = first_objects(&scene, count, 6144);
                if config.lfe {
                    inputs.push(lfe_input.clone());
                }
                let (frames, record, committed) = encode_with_dry(config, &objects, &inputs);
                assert_eq!(record.iframes, [0, 1, 3], "{count} 个对象");
                let mut state = ReadState::default();
                let continuous: Vec<_> = frames
                    .iter()
                    .map(|frame| read_frame(frame, count, &mut state).expect("连续读"))
                    .collect();
                for (k, (read, rows)) in continuous.iter().zip(&committed).enumerate() {
                    assert_eq!(&read_dry(&read.ajoc), rows, "{count} 个对象，第 {k} 帧");
                    assert_eq!(read.lfe.is_some(), config.lfe);
                    assert_eq!(read.aspx.is_some(), config.aspx);
                }
                for (index, &entry) in record.iframes.iter().enumerate() {
                    let next = record
                        .iframes
                        .get(index.saturating_add(1))
                        .copied()
                        .unwrap_or(record.frames);
                    let mut cold = ReadState::default();
                    for k in entry..next {
                        let k = usize::try_from(k).expect("帧号");
                        let read = read_frame(frames.get(k).expect("帧"), count, &mut cold)
                            .expect("从入口可读");
                        assert_eq!(Some(&read), continuous.get(k), "第 {k} 帧");
                    }
                }
                if let RateControl::Constant(rate) = config.rate {
                    for (k, frame) in frames.iter().enumerate() {
                        let k = u64::try_from(k).expect("帧号");
                        assert_eq!(Ok(frame.len()), rate.frame_bytes(k));
                    }
                }
            }
        }
        /// 粗量化只改 dry 的取级与码值（ADR-0013 第 2 条）。固定量化下 LFE、核心谱、A-SPX 包络和两份 OAMD 都与细量化
        /// 相同；dry 各项都是偶数的细量化索引，依赖帧按粗量化码值对上一帧做时间差分。两种码率下，连续读回的索引等于
        /// 编码器逐帧选定的索引，从每个入口冷启的读端到下一入口前与连续读相同，dry 位数少于细量化；恒定码率的帧长等于
        /// 预算。
        #[test]
        fn coarse_quantization_changes_only_the_dry_levels() {
            let (objects, inputs) = event5(true);
            let fixed_rate = AjocConfig {
                downmix: AjocDownmix::Dynamic,
                aspx: true,
                lfe: true,
                dependency: dependency(3, true, true),
                ..CONFIG
            };
            let constant = AjocConfig {
                aspx: false,
                rate: RateControl::Constant(ConstantBitRate::new(128_000).expect("码率合法")),
                ..fixed_rate
            };
            let coarse = AjocParameterCoding {
                quantization: AjocQuantization::Coarse,
                ..AjocParameterCoding::DENSE
            };
            for fine in [fixed_rate, constant] {
                let config = AjocConfig {
                    parameters: coarse,
                    ..fine
                };
                let (fine_frames, fine_record) = encode_with(fine, &objects, &inputs, 16_384);
                let (frames, record, committed) = encode_with_dry(config, &objects, &inputs);
                assert_eq!(record.iframes, fine_record.iframes);
                assert_eq!(record.parameters, coarse);
                let mut fine_state = ReadState::default();
                let mut state = ReadState::default();
                let mut continuous = Vec::with_capacity(frames.len());
                let mut time_rows = 0;
                for (k, ((fine_frame, frame), rows)) in
                    fine_frames.iter().zip(&frames).zip(&committed).enumerate()
                {
                    let reference = read_frame(fine_frame, 5, &mut fine_state).expect("连续读");
                    let read = read_frame(frame, 5, &mut state).expect("连续读");
                    assert_eq!(&read_dry(&read.ajoc), rows, "第 {k} 帧");
                    assert!(
                        read.ajoc
                            .rows
                            .iter()
                            .flatten()
                            .flatten()
                            .all(|q| q.is_multiple_of(2)),
                        "第 {k} 帧"
                    );
                    assert!(
                        read.ajoc
                            .quantizations
                            .iter()
                            .all(|&q| q == Some(AjocQuantization::Coarse))
                    );
                    assert_eq!(
                        Some(&read.ajoc.dry_bits),
                        record.dry_bits.get(k),
                        "第 {k} 帧"
                    );
                    if config.rate == RateControl::Fixed {
                        assert_eq!(
                            (
                                &read.lfe,
                                &read.core,
                                &read.aspx,
                                &read.core_oamd,
                                &read.upmix_oamd
                            ),
                            (
                                &reference.lfe,
                                &reference.core,
                                &reference.aspx,
                                &reference.core_oamd,
                                &reference.upmix_oamd
                            ),
                            "第 {k} 帧"
                        );
                    }
                    time_rows += read.ajoc.time_rows;
                    continuous.push(read);
                }
                assert!(time_rows > 0);
                for (index, &entry) in record.iframes.iter().enumerate() {
                    let next = record
                        .iframes
                        .get(index.saturating_add(1))
                        .copied()
                        .unwrap_or(record.frames);
                    let mut cold = ReadState::default();
                    for k in entry..next {
                        let k = usize::try_from(k).expect("帧号");
                        let read = read_frame(frames.get(k).expect("帧"), 5, &mut cold)
                            .expect("从入口可读");
                        assert_eq!(
                            Some(&read),
                            continuous.get(k),
                            "从第 {entry} 帧起的第 {k} 帧"
                        );
                    }
                }
                let total = |bits: &[usize]| bits.iter().sum::<usize>();
                assert!(total(&record.dry_bits) < total(&fine_record.dry_bits));
                if let RateControl::Constant(rate) = config.rate {
                    for (k, frame) in frames.iter().enumerate() {
                        let k = u64::try_from(k).expect("帧号");
                        assert_eq!(Ok(frame.len()), rate.frame_bytes(k));
                    }
                }
            }
        }

        /// 对象恢复存在后的第一帧只用频率差分（ADR-0012 第 3、4 条）：锚点 4 的输入前 8192 或 9000 个采样为零，第 1–3 帧
        /// 缺席，在依赖帧第 4 帧恢复。读端不为缺席对象保留前值，连续读回的 dry 索引仍等于编码器逐帧选定的索引。两个数据点
        /// 时缺席与恢复的帧相同，恢复帧的第二个数据点仍可对本帧第一个数据点做时间差分（ADR-0014 第 2、3 条）。第 4 帧的
        /// 前一半只依赖采样 8479 及以前，起点为 9000 时第一个数据点是零行，对象因第二个数据点而存在。
        #[test]
        fn returning_objects_restart_with_frequency_differences() {
            for (onset, data_points) in [
                (8192, AjocDataPoints::One),
                (8192, AjocDataPoints::Two),
                (9000, AjocDataPoints::One),
                (9000, AjocDataPoints::Two),
            ] {
                let (objects, mut inputs) = anchors();
                for sample in inputs.get_mut(4).expect("锚点 4").iter_mut().take(onset) {
                    *sample = 0.0;
                }
                for input in &mut inputs {
                    input.truncate(16_384);
                }
                let config = AjocConfig {
                    downmix: AjocDownmix::Dynamic,
                    parameters: AjocParameterCoding {
                        sparse: true,
                        absent_objects: true,
                        data_points,
                        ..AjocParameterCoding::DENSE
                    },
                    dependency: dependency(100, true, true),
                    ..CONFIG
                };
                let (frames, record, committed) = encode_with_dry(config, &objects, &inputs);
                assert_eq!(record.iframes, [0, 1]);
                let label = format!("起点 {onset}、{data_points:?}");
                let mut state = ReadState::default();
                let mut present = Vec::new();
                let mut time_rows = 0;
                let mut returning = None;
                for (k, (frame, rows)) in frames.iter().zip(&committed).enumerate() {
                    let read = read_frame(frame, 5, &mut state)
                        .unwrap_or_else(|missing| panic!("{label} 第 {k} 帧缺少 {missing:?}"));
                    assert_eq!(&read_dry(&read.ajoc), rows, "{label} 第 {k} 帧");
                    assert_eq!(
                        read.ajoc.second.is_some(),
                        data_points == AjocDataPoints::Two
                    );
                    present.push(*read.ajoc.present.get(4).expect("锚点 4"));
                    time_rows += read.ajoc.time_rows;
                    if k == 4 {
                        returning = Some(read.ajoc);
                    }
                }
                assert_eq!(
                    present.get(..6),
                    Some([true, false, false, false, true, true].as_slice()),
                    "{label}"
                );
                assert!(time_rows > 0);
                let returning = returning.expect("第 4 帧");
                if let Some(second) = &returning.second {
                    assert!(second.time_rows > 0, "{label}");
                    let silent = |rows: &[AjocDryRow]| {
                        rows.get(4)
                            .expect("锚点 4")
                            .iter()
                            .flatten()
                            .all(|&q| q == FINE_DRY_ZERO)
                    };
                    assert_eq!(
                        (silent(&returning.rows), silent(&second.rows)),
                        (onset == 9000, false),
                        "{label}"
                    );
                }
            }
        }

        /// 第二个数据点只改 A-JOC 参数（ADR-0014 第 2–4 条）。固定量化下 LFE、核心谱、A-SPX 包络和两份 OAMD 都与单数据点
        /// 相同，始终独占一路的锚点 2–4 在两个数据点都取单数据点的行。两种码率下，连续读回的两个数据点等于编码器逐帧选定
        /// 的索引；I 帧的第二个数据点只用频率差分，依赖帧的第二个数据点对第一个数据点做时间差分。从每个入口冷启的读端到
        /// 下一入口前与连续读相同，非入口帧冷启时缺少前值；恒定码率的帧长等于预算。
        #[test]
        fn two_points_change_only_the_parameters() {
            let (objects, inputs) = event5(true);
            let fixed_rate = AjocConfig {
                downmix: AjocDownmix::Dynamic,
                aspx: true,
                lfe: true,
                dependency: dependency(3, true, true),
                ..CONFIG
            };
            let constant = AjocConfig {
                aspx: false,
                rate: RateControl::Constant(ConstantBitRate::new(128_000).expect("码率合法")),
                ..fixed_rate
            };
            let two = AjocParameterCoding {
                data_points: AjocDataPoints::Two,
                ..AjocParameterCoding::DENSE
            };
            for one in [fixed_rate, constant] {
                let config = AjocConfig {
                    parameters: two,
                    ..one
                };
                let (single, single_record) = encode_with(one, &objects, &inputs, 16_384);
                let (frames, record, committed) = encode_with_dry(config, &objects, &inputs);
                assert_eq!(record.iframes, single_record.iframes);
                assert_eq!(record.parameters, two);
                let mut single_state = ReadState::default();
                let mut state = ReadState::default();
                let mut continuous = Vec::with_capacity(frames.len());
                let mut second_time_rows = 0;
                for (k, ((single_frame, frame), rows)) in
                    single.iter().zip(&frames).zip(&committed).enumerate()
                {
                    let reference = read_frame(single_frame, 5, &mut single_state).expect("连续读");
                    let read = read_frame(frame, 5, &mut state).expect("连续读");
                    assert_eq!(&read_dry(&read.ajoc), rows, "第 {k} 帧");
                    assert_eq!(read.independent, reference.independent, "第 {k} 帧");
                    assert_eq!(
                        read.ajoc.no_time_differential, read.independent,
                        "第 {k} 帧"
                    );
                    assert_eq!(
                        Some(&read.ajoc.dry_bits),
                        record.dry_bits.get(k),
                        "第 {k} 帧"
                    );
                    let second = read.ajoc.second.as_ref().expect("两个数据点");
                    assert_eq!(second.start, 16, "第 {k} 帧");
                    if read.independent {
                        assert_eq!(read.ajoc.time_rows, 0, "第 {k} 帧");
                    }
                    second_time_rows += second.time_rows;
                    if one.rate == RateControl::Fixed {
                        assert_eq!(
                            (&read.lfe, &read.core, &read.aspx),
                            (&reference.lfe, &reference.core, &reference.aspx),
                            "第 {k} 帧"
                        );
                        assert_eq!(
                            (&read.core_oamd, &read.upmix_oamd),
                            (&reference.core_oamd, &reference.upmix_oamd),
                            "第 {k} 帧"
                        );
                        for object in 2..5 {
                            let expected = reference.ajoc.rows.get(object);
                            assert_eq!(
                                (read.ajoc.rows.get(object), second.rows.get(object)),
                                (expected, expected),
                                "第 {k} 帧对象 {object}"
                            );
                        }
                    }
                    continuous.push(read);
                }
                assert!(second_time_rows > 0);
                for (index, &entry) in record.iframes.iter().enumerate() {
                    let next = record
                        .iframes
                        .get(index.saturating_add(1))
                        .copied()
                        .unwrap_or(record.frames);
                    let mut cold = ReadState::default();
                    for k in entry..next {
                        let k = usize::try_from(k).expect("帧号");
                        let frame = frames.get(k).expect("帧");
                        let read = read_frame(frame, 5, &mut cold).expect("从入口可读");
                        assert_eq!(
                            Some(&read),
                            continuous.get(k),
                            "从第 {entry} 帧起的第 {k} 帧"
                        );
                    }
                }
                for (k, frame) in frames.iter().enumerate() {
                    let k = u64::try_from(k).expect("帧号");
                    if !record.iframes.contains(&k) {
                        let cold = read_frame(frame, 5, &mut ReadState::default());
                        assert_eq!(cold.map(|_| ()), Err(Missing::CoreOamd), "第 {k} 帧");
                    }
                }
                let total = |bits: &[usize]| bits.iter().sum::<usize>();
                assert!(total(&record.dry_bits) > total(&single_record.dry_bits));
                if let RateControl::Constant(rate) = config.rate {
                    for (k, frame) in frames.iter().enumerate() {
                        let k = u64::try_from(k).expect("帧号");
                        assert_eq!(Ok(frame.len()), rate.frame_bytes(k));
                    }
                }
            }
        }

        /// 对象 0 在第 3 帧参数窗的中点 6432 从左前跳到与对象 1 共用的右前（ADR-0014 第 4 条）。单数据点按整窗共享求解，
        /// 两个对象在第 3 帧都离开锚点解；两个数据点时，前一半的路由仍各自独占，第一个数据点与第 2 帧相同，后一半按共享
        /// 求解，对象 0 在右前一路取到非零系数。跳变前两个数据点都等于单数据点的行；核心谱与两份 OAMD 与单数据点逐帧相同。
        #[test]
        fn a_mid_frame_jump_gets_its_own_data_point() {
            let right = RoomPosition {
                x: 1.0,
                ..LEFT_FRONT
            };
            let mut jumping = fixed(LEFT_FRONT, 0.0);
            jumping.position.events.push(Event {
                sample: 6432,
                duration: 0,
                target: right,
            });
            let objects = [jumping, fixed(right, 0.0)];
            let inputs = [pcm(12_288, 3, 1000.0), pcm(12_288, 5, 3000.0)];
            let one = AjocConfig {
                downmix: AjocDownmix::Dynamic,
                ..CONFIG
            };
            let two = AjocConfig {
                parameters: AjocParameterCoding {
                    data_points: AjocDataPoints::Two,
                    ..AjocParameterCoding::DENSE
                },
                ..one
            };
            // 第 3 帧参数窗从 3 × 2048 − 736 = 5408 起，后一半从 5408 + 1024 起。
            let schedule = ObjectSchedule::new(&objects, GainRamps::Reject).expect("合法");
            let halves =
                point_routes::<AJOC_CORE_CHANNELS>(&schedule, None, 5408, Some(16), 12_288);
            let anchor = |channel| ObjectRoute::Anchor {
                channel,
                fixed_gain: Some(crate::oamd::ObjectGain::UNITY),
            };
            assert_eq!(
                halves,
                [vec![anchor(0), anchor(1)], vec![ObjectRoute::Shared; 2]]
            );
            assert_eq!(
                point_routes::<AJOC_CORE_CHANNELS>(&schedule, None, 5408, None, 12_288),
                [vec![ObjectRoute::Shared; 2]]
            );
            let (single, _) = encode_with(one, &objects, &inputs, 12_288);
            let (frames, _, committed) = encode_with_dry(two, &objects, &inputs);
            // 两个数据点逐帧等于从完整输入独立排出的分段估计，后一半在第 3 帧按核心误差共享求解。
            let expected = expected_frames(
                &objects,
                &inputs,
                PARAMETER_WINDOW_OFFSET,
                false,
                |_, _| 0,
                Estimation {
                    second_slot: Some(16),
                    ..PLAIN
                },
            );
            assert_eq!(committed.len(), expected.parts.len());
            for (k, ((dry, (_, first, _)), second)) in committed
                .iter()
                .zip(&expected.parts)
                .zip(&expected.second_rows)
                .enumerate()
            {
                assert_eq!(dry.points, [first.clone(), second.clone()], "第 {k} 帧");
            }
            let mut single_state = ReadState::default();
            let mut state = ReadState::default();
            let mut reads = Vec::new();
            for (k, (single_frame, frame)) in single.iter().zip(&frames).enumerate() {
                let reference = read_frame(single_frame, 2, &mut single_state).expect("连续读");
                let read = read_frame(frame, 2, &mut state).expect("连续读");
                assert_eq!(
                    (&read.core, &read.core_oamd, &read.upmix_oamd),
                    (&reference.core, &reference.core_oamd, &reference.upmix_oamd),
                    "第 {k} 帧"
                );
                assert_eq!(Some(&read_dry(&read.ajoc)), committed.get(k), "第 {k} 帧");
                reads.push((reference.ajoc, read.ajoc));
            }
            let second_rows =
                |read: &ReadAjoc| read.second.as_ref().expect("两个数据点").rows.clone();
            for (k, (reference, read)) in reads.iter().enumerate().take(3) {
                assert_eq!(
                    (&read.rows, &second_rows(read)),
                    (&reference.rows, &reference.rows),
                    "第 {k} 帧"
                );
            }
            let (before, _) = reads.get(2).expect("第 2 帧");
            let (reference, read) = reads.get(3).expect("第 3 帧");
            assert_eq!(read.rows, before.rows, "第一个数据点仍是跳变前的锚点解");
            for object in 0..2 {
                assert_ne!(
                    reference.rows.get(object),
                    before.rows.get(object),
                    "对象 {object}"
                );
            }
            let zero = [FINE_DRY_ZERO; AJOC_PARAMETER_BANDS];
            let right_row = |rows: &[AjocDryRow]| {
                *rows
                    .first()
                    .and_then(|row| row.get(1))
                    .expect("对象 0 的右前")
            };
            assert_eq!(right_row(&read.rows), zero);
            assert_ne!(right_row(&second_rows(read)), zero);
        }

        /// 两个无关粉噪对象同在中置，第三个对象独占左前，各 16384 个采样（ADR-0015 第 4 条）。
        fn shared_pair() -> (Vec<ObjectMetadata>, Vec<Vec<f32>>) {
            let (_, mut inputs) = pink_objects(3);
            for input in &mut inputs {
                input.truncate(16_384);
            }
            let centre = RoomPosition {
                x: 0.0,
                ..LEFT_FRONT
            };
            let objects = vec![
                fixed(centre, 0.0),
                fixed(centre, 0.0),
                fixed(LEFT_FRONT, 0.0),
            ];
            (objects, inputs)
        }

        /// 不进入下混的对象本体不应占用去相关器。保留同一份 OAMD，仅改变静音对象的源 PCM。
        #[test]
        fn a_muted_source_cannot_take_the_shared_pairs_decorrelator() {
            let (mut objects, mut inputs) = shared_pair();
            objects.last_mut().unwrap().gain_db = Timeline::fixed(f64::NEG_INFINITY);
            let config = AjocConfig {
                downmix: AjocDownmix::Dynamic,
                parameters: AjocParameterCoding {
                    decorrelators: 1,
                    sparse: true,
                    bands: AjocBands::new(7).unwrap().into(),
                    ..AjocParameterCoding::DENSE
                },
                ..CONFIG
            };
            let (_, _, noisy) = encode_with_dry(config, &objects, &inputs);
            inputs.last_mut().unwrap().fill(0.0);
            let (_, _, silent) = encode_with_dry(config, &objects, &inputs);
            assert!(
                silent
                    .iter()
                    .flat_map(|frame| &frame.wet)
                    .any(|point| { point.iter().take(2).all(|row| !is_wet_silent(row)) }),
                "对照中的两个中置对象应实际使用 wet"
            );
            for (with_source, without_source) in noisy.iter().zip(&silent) {
                assert_eq!(with_source.wet, without_source.wet);
                assert!(
                    with_source
                        .wet
                        .iter()
                        .all(|point| is_wet_silent(point.last().unwrap()))
                );
            }
        }

        /// ADR-0015：去相关器只改 A-JOC 参数。固定量化时核心、两份 OAMD 和 dry 行都与不写去相关器时逐帧相同；独立读回的
        /// wet 行等于编码器选定的行，记录的 dry 与 wet 位数等于读出的位数。共用中置的两个对象在有信号的帧逐带写对象 0
        /// 为正、对象 1 为负的第一路 wet；独占左前的对象没有 wet，稀疏矩阵省略它的全部 wet 行。依赖帧的 wet 行可对上一帧
        /// 做时间差分：只有 dry 前值的读端在这些帧报缺 wet 前值，从入口冷启的读端与连续读的结果相同。
        #[test]
        fn decorrelators_change_only_the_parameters() {
            let (objects, inputs) = shared_pair();
            let base = AjocConfig {
                downmix: AjocDownmix::Dynamic,
                dependency: dependency(3, true, false),
                ..CONFIG
            };
            for parameters in [
                AjocParameterCoding {
                    decorrelators: 1,
                    ..AjocParameterCoding::DENSE
                },
                AjocParameterCoding {
                    decorrelators: 2,
                    sparse: true,
                    absent_objects: true,
                    ..AjocParameterCoding::DENSE
                },
                AjocParameterCoding {
                    decorrelators: 3,
                    sparse: true,
                    quantization: AjocQuantization::Coarse,
                    data_points: AjocDataPoints::Two,
                    ..AjocParameterCoding::DENSE
                },
            ] {
                let without = AjocConfig {
                    parameters: AjocParameterCoding {
                        decorrelators: 0,
                        ..parameters
                    },
                    ..base
                };
                let config = AjocConfig { parameters, ..base };
                let (single, single_record) = encode_with(without, &objects, &inputs, 16_384);
                let (frames, record, committed) = encode_with_dry(config, &objects, &inputs);
                assert_eq!(record.parameters, parameters);
                assert_eq!(record.iframes, single_record.iframes);
                assert_eq!(frames.len(), 10);
                assert_eq!(single_record.wet_bits, [0; 10]);
                let decorrelators = usize::from(parameters.decorrelators);
                let mut single_state = ReadState::default();
                let mut state = ReadState::default();
                let mut continuous = Vec::with_capacity(frames.len());
                let mut missing_wet = 0;
                for (k, ((single_frame, frame), rows)) in
                    single.iter().zip(&frames).zip(&committed).enumerate()
                {
                    let reference = read_frame(single_frame, 3, &mut single_state).expect("连续读");
                    let mut dry_only = ReadState {
                        wet: None,
                        ..state.clone()
                    };
                    let read = read_frame(frame, 3, &mut state).expect("连续读");
                    match read_frame(frame, 3, &mut dry_only) {
                        Ok(other) => assert_eq!(other, read, "第 {k} 帧"),
                        Err(Missing::Dry(MissingPrevious {
                            matrix: AjocMatrix::Wet,
                            ..
                        })) => missing_wet += 1,
                        Err(other) => panic!("第 {k} 帧缺少 {other:?}"),
                    }
                    assert_eq!(read.ajoc.decorrelators, vec![true; decorrelators]);
                    assert_eq!(&read_dry(&read.ajoc), rows, "第 {k} 帧");
                    assert_eq!(
                        (Some(&read.ajoc.dry_bits), Some(&read.ajoc.wet_bits)),
                        (record.dry_bits.get(k), record.wet_bits.get(k)),
                        "第 {k} 帧"
                    );
                    assert_eq!(read.independent, reference.independent, "第 {k} 帧");
                    if read.independent {
                        assert_eq!(read.ajoc.wet_time_rows, 0, "第 {k} 帧");
                    }
                    assert_eq!(
                        (&read.core, &read.core_oamd, &read.upmix_oamd),
                        (&reference.core, &reference.core_oamd, &reference.upmix_oamd),
                        "第 {k} 帧"
                    );
                    assert_eq!(
                        read_dry(&read.ajoc).points,
                        read_dry(&reference.ajoc).points,
                        "第 {k} 帧"
                    );
                    let silent = [[FINE_WET_ZERO; AJOC_PARAMETER_BANDS]; 7];
                    for point in &rows.wet {
                        assert_eq!(point.get(2), Some(&silent), "第 {k} 帧独占左前的对象");
                        if !(1..=7).contains(&k) {
                            continue;
                        }
                        let first = |object: usize| {
                            *point
                                .get(object)
                                .and_then(|row| row.first())
                                .expect("对象的第一路")
                        };
                        // 半窗的首个参数带只有一个 QMF 子带的 16 个时隙，dry 量化误差可让一个对象独占缺少的部分。
                        let skipped = usize::from(rows.wet.len() == 2);
                        for (band, (&a, &b)) in first(0)
                            .iter()
                            .zip(first(1).iter())
                            .enumerate()
                            .skip(skipped)
                        {
                            assert!(
                                a > FINE_WET_ZERO && b < FINE_WET_ZERO,
                                "第 {k} 帧第 {band} 带：{a} {b}"
                            );
                        }
                    }
                    if parameters.sparse && (1..=8).contains(&k) {
                        assert_eq!(
                            read.ajoc.wet_masks.get(2),
                            Some(&Some([false; 7])),
                            "第 {k} 帧"
                        );
                    }
                    continuous.push(read);
                }
                assert!(missing_wet > 0, "{parameters:?}");
                for (index, &entry) in record.iframes.iter().enumerate() {
                    let next = record
                        .iframes
                        .get(index.saturating_add(1))
                        .copied()
                        .unwrap_or(record.frames);
                    let mut cold = ReadState::default();
                    for k in entry..next {
                        let k = usize::try_from(k).expect("帧号");
                        let read = read_frame(frames.get(k).expect("帧"), 3, &mut cold)
                            .expect("从入口可读");
                        assert_eq!(
                            Some(&read),
                            continuous.get(k),
                            "从第 {entry} 帧起的第 {k} 帧"
                        );
                    }
                }
            }
        }

        /// 去相关器与对象缺席、时间差分同用（ADR-0015 第 3 条）：共用中置的对象 1 前 8192 个采样静音，dry 与 wet 都为零，
        /// 第 1–3 帧缺席，第 4 帧带着非零的第一路 wet 返回。逐帧送入时，编码器每帧之后留作时间差分前值的 dry 与 wet
        /// 行都与连续读端持有的前值相同，缺席对象为 `None`，所以返回的对象只用频率差分；在场对象的 wet 在依赖帧可做
        /// 时间差分。
        #[test]
        fn returning_shared_objects_restart_wet_with_frequency_differences() {
            let (objects, mut inputs) = shared_pair();
            for sample in inputs.get_mut(1).expect("对象 1").iter_mut().take(8192) {
                *sample = 0.0;
            }
            for data_points in [AjocDataPoints::One, AjocDataPoints::Two] {
                let config = AjocConfig {
                    downmix: AjocDownmix::Dynamic,
                    parameters: AjocParameterCoding {
                        decorrelators: 2,
                        sparse: true,
                        absent_objects: true,
                        data_points,
                        ..AjocParameterCoding::DENSE
                    },
                    dependency: dependency(100, true, false),
                    ..CONFIG
                };
                let mut encoder = FiveChannelAjocEncoder::new(config, &objects).expect("配置合法");
                let mut chunks: Vec<_> = inputs.iter().map(|input| input.chunks(2048)).collect();
                let mut state = ReadState::default();
                let mut present = Vec::new();
                let mut returning = None;
                let mut wet_time_rows = 0;
                loop {
                    let pieces: Vec<&[f32]> =
                        chunks.iter_mut().filter_map(Iterator::next).collect();
                    if pieces.is_empty() {
                        break;
                    }
                    for frame in encoder.push(&pieces).expect("应能编码") {
                        let k = present.len();
                        let read = read_frame(&frame, 3, &mut state).unwrap_or_else(|missing| {
                            panic!("{data_points:?} 第 {k} 帧缺少 {missing:?}")
                        });
                        assert_eq!(
                            (Some(&encoder.previous_dry), Some(&encoder.previous_wet)),
                            (state.dry.as_ref(), state.wet.as_ref()),
                            "{data_points:?} 第 {k} 帧"
                        );
                        present.push(*read.ajoc.present.get(1).expect("对象 1"));
                        wet_time_rows += read.ajoc.wet_time_rows;
                        if k == 4 {
                            returning = Some(read.ajoc);
                        }
                    }
                }
                assert_eq!(
                    present.get(..6),
                    Some([true, false, false, false, true, true].as_slice()),
                    "{data_points:?}"
                );
                assert!(wet_time_rows > 0, "{data_points:?}");
                let returning = returning.expect("第 4 帧");
                assert!(!returning.no_time_differential, "{data_points:?}");
                let first = returning
                    .last_wet_rows()
                    .get(1)
                    .and_then(|row| row.first())
                    .expect("对象 1 的第一路");
                assert!(
                    first.iter().any(|&index| index != FINE_WET_ZERO),
                    "{data_points:?}"
                );
            }
        }

        /// 恒定码率的预算含 wet 码字：每帧仍补足预算，独立读回的参数等于选定的候选。wet 占用码率，五路核心的比例因子
        /// 偏移合计不小于不写去相关器时。
        #[test]
        fn constant_rate_budgets_include_the_wet_rows() {
            let (objects, inputs) = shared_pair();
            let rate = ConstantBitRate::new(128_000).expect("码率合法");
            let without = AjocConfig {
                downmix: AjocDownmix::Dynamic,
                rate: RateControl::Constant(rate),
                dependency: dependency(3, true, true),
                ..CONFIG
            };
            let config = AjocConfig {
                parameters: AjocParameterCoding {
                    decorrelators: 2,
                    sparse: true,
                    ..AjocParameterCoding::DENSE
                },
                ..without
            };
            let (_, single_record) = encode_with(without, &objects, &inputs, 16_384);
            let (frames, record, committed) = encode_with_dry(config, &objects, &inputs);
            let mut state = ReadState::default();
            for (k, (frame, rows)) in frames.iter().zip(&committed).enumerate() {
                assert_eq!(
                    Ok(frame.len()),
                    rate.frame_bytes(u64::try_from(k).expect("帧号"))
                );
                let read = read_frame(frame, 3, &mut state).expect("连续读");
                assert_eq!(&read_dry(&read.ajoc), rows, "第 {k} 帧");
                assert_eq!(
                    Some(&read.ajoc.wet_bits),
                    record.wet_bits.get(k),
                    "第 {k} 帧"
                );
            }
            assert!(record.wet_bits.iter().any(|&bits| bits > 0));
            let offsets = |record: &AjocRecord| {
                record
                    .constant_rate
                    .iter()
                    .map(|frame| u32::from(frame.scale_factor_offset))
                    .sum::<u32>()
            };
            assert!(offsets(&record) >= offsets(&single_record));
        }

        /// ADR-0019：余量细化与跨帧写法、两路去相关器同用。共用中置的两个对象的 dry 与 wet 随细化后的核心误差重估，
        /// 统一偏移相同的细化帧中至少一帧与统一偏移时不同。连续读回的索引等于编码器逐帧选定的索引，记录的位数等于
        /// 读出的位数，帧长等于预算；从每个入口冷启的读端到下一入口前与连续读相同。
        #[test]
        fn refinement_commits_the_accepted_parameters() {
            let (objects, inputs) = shared_pair();
            let rate = ConstantBitRate::new(128_000).expect("码率合法");
            let uniform = AjocConfig {
                downmix: AjocDownmix::Dynamic,
                rate: RateControl::Constant(rate),
                parameters: AjocParameterCoding {
                    decorrelators: 2,
                    sparse: true,
                    ..AjocParameterCoding::DENSE
                },
                dependency: dependency(3, true, true),
                ..CONFIG
            };
            let config = AjocConfig {
                allocation: CoreAllocation::RefineWithFill,
                ..uniform
            };
            let (_, uniform_record, uniform_dry) = encode_with_dry(uniform, &objects, &inputs);
            let (frames, record, committed) = encode_with_dry(config, &objects, &inputs);
            assert_eq!(record.iframes, uniform_record.iframes);
            let changed = committed
                .iter()
                .zip(&uniform_dry)
                .zip(
                    record
                        .constant_rate
                        .iter()
                        .zip(&uniform_record.constant_rate),
                )
                .filter(|((ours, theirs), (step, uniform_step))| {
                    step.scale_factor_offset == uniform_step.scale_factor_offset
                        && step.refined_channels.contains(&true)
                        && ours != theirs
                })
                .count();
            assert!(changed > 0);
            let mut state = ReadState::default();
            let continuous: Vec<_> = frames
                .iter()
                .map(|frame| read_frame(frame, 3, &mut state).expect("连续读"))
                .collect();
            for (k, ((frame, read), rows)) in
                frames.iter().zip(&continuous).zip(&committed).enumerate()
            {
                assert_eq!(
                    Ok(frame.len()),
                    rate.frame_bytes(u64::try_from(k).expect("帧号"))
                );
                assert_eq!(&read_dry(&read.ajoc), rows, "第 {k} 帧");
                assert_eq!(
                    Some(&read.ajoc.dry_bits),
                    record.dry_bits.get(k),
                    "第 {k} 帧"
                );
                assert_eq!(
                    Some(&read.ajoc.wet_bits),
                    record.wet_bits.get(k),
                    "第 {k} 帧"
                );
            }
            for (index, &entry) in record.iframes.iter().enumerate() {
                let next = record
                    .iframes
                    .get(index.saturating_add(1))
                    .copied()
                    .unwrap_or(record.frames);
                let mut cold = ReadState::default();
                for k in entry..next {
                    let k = usize::try_from(k).expect("帧号");
                    let frame = frames.get(k).expect("帧");
                    let read = read_frame(frame, 3, &mut cold).expect("从入口可读");
                    assert_eq!(
                        Some(&read),
                        continuous.get(k),
                        "从第 {entry} 帧起的第 {k} 帧"
                    );
                }
            }
        }

        /// 五个对象各自独占一个锚点时 dry 已完整，任何去相关器都不写 wet：稀疏矩阵省略全部 wet 行，wet 位数为零；
        /// 稠密矩阵每个对象每路写一个 23 位的零行。核心、OAMD 与 dry 行与不写去相关器时相同。
        #[test]
        fn exclusive_anchors_need_no_wet() {
            let (objects, inputs) = anchors();
            let without = AjocConfig {
                downmix: AjocDownmix::Dynamic,
                ..CONFIG
            };
            let (single, _) = encode_with(without, &objects, &inputs, 48_000);
            for sparse in [false, true] {
                let config = AjocConfig {
                    parameters: AjocParameterCoding {
                        decorrelators: 2,
                        sparse,
                        ..AjocParameterCoding::DENSE
                    },
                    ..without
                };
                let (frames, record, committed) = encode_with_dry(config, &objects, &inputs);
                assert_eq!(frames.len(), single.len());
                let expected = if sparse { 0 } else { 5 * 2 * 23 };
                assert!(record.wet_bits.iter().all(|&bits| bits == expected));
                let mut single_state = ReadState::default();
                let mut state = ReadState::default();
                for (k, ((single_frame, frame), rows)) in
                    single.iter().zip(&frames).zip(&committed).enumerate()
                {
                    let reference = read_frame(single_frame, 5, &mut single_state).expect("连续读");
                    let read = read_frame(frame, 5, &mut state).expect("连续读");
                    assert!(rows.wet.iter().flatten().all(is_wet_silent), "第 {k} 帧");
                    assert_eq!(&read_dry(&read.ajoc), rows, "第 {k} 帧");
                    assert_eq!(
                        (
                            &read.core,
                            &read.core_oamd,
                            &read.upmix_oamd,
                            &read.ajoc.rows
                        ),
                        (
                            &reference.core,
                            &reference.core_oamd,
                            &reference.upmix_oamd,
                            &reference.ajoc.rows
                        ),
                        "第 {k} 帧"
                    );
                    let masks = if sparse { Some([false; 7]) } else { None };
                    assert!(read.ajoc.wet_masks.iter().all(|&mask| mask == masks));
                }
            }
        }

        /// 读出的一个数据点按各对象的 `ajoc_num_bands_code` 展开到 64 个 QMF 子带，缺席对象为 `None`（ADR-0016 第 2 条）。
        fn subband_rows(
            rows: &[AjocDryRow],
            codes: &[Option<u8>],
        ) -> Vec<Option<[[u8; 64]; AJOC_CORE_CHANNELS]>> {
            rows.iter()
                .zip(codes)
                .map(|(row, code)| {
                    code.map(|code| {
                        let count = AJOC_NUM_BANDS.get(usize::from(code)).expect("表 78 的码值");
                        let map = AjocBands::new(*count)
                            .expect("表 78 的带数")
                            .subband_bands();
                        row.map(|values| {
                            map.map(|band| *values.get(usize::from(band)).expect("参数带"))
                        })
                    })
                })
                .collect()
        }

        /// 带数约简只改写法（ADR-0016 第 2–4 条）。固定量化下 LFE、核心谱、A-SPX 包络、两份 OAMD、存在标志都与不约简
        /// 相同，读出的各行展开到 64 个 QMF 子带后也相同，dry 位数合计更少。两种码率下，连续读回的各数据点展开后等于
        /// 编码器选定的行；对象 0 跳到右前时与锚点 1 共用一路，两者在单带与多带之间切换，读端断言带数改变的对象不对
        /// 上一帧做时间差分，带数不变的对象仍做时间差分。记录的约简对象数与 dry 位数都等于读出的值；从每个入口冷启的
        /// 读端到下一入口前与连续读相同，恒定码率的帧长等于预算。
        #[test]
        fn band_reduction_changes_only_the_writing() {
            let (objects, inputs) = event5(true);
            let fixed_rate = AjocConfig {
                downmix: AjocDownmix::Dynamic,
                aspx: true,
                lfe: true,
                dependency: dependency(3, true, true),
                ..CONFIG
            };
            let constant = AjocConfig {
                aspx: false,
                rate: RateControl::Constant(ConstantBitRate::new(128_000).expect("码率合法")),
                ..fixed_rate
            };
            let codings = [
                AjocParameterCoding {
                    sparse: true,
                    absent_objects: true,
                    ..AjocParameterCoding::DENSE
                },
                AjocParameterCoding {
                    quantization: AjocQuantization::Coarse,
                    data_points: AjocDataPoints::Two,
                    ..AjocParameterCoding::DENSE
                },
            ];
            for base in [fixed_rate, constant] {
                for coding in codings {
                    let label = format!("{:?}、{coding:?}", base.rate);
                    let plain = AjocConfig {
                        parameters: coding,
                        ..base
                    };
                    let config = AjocConfig {
                        parameters: AjocParameterCoding {
                            reduce_bands: true,
                            ..coding
                        },
                        ..base
                    };
                    let (plain_frames, plain_record) =
                        encode_with(plain, &objects, &inputs, 16_384);
                    let (frames, record, committed) = encode_with_dry(config, &objects, &inputs);
                    assert_eq!(record.iframes, plain_record.iframes, "{label}");
                    assert_eq!(record.parameters, config.parameters, "{label}");
                    assert_eq!(
                        plain_record.reduced_objects,
                        vec![0; frames.len()],
                        "{label}"
                    );
                    let mut plain_state = ReadState::default();
                    let mut state = ReadState::default();
                    let mut continuous: Vec<ReadFrame> = Vec::with_capacity(frames.len());
                    let (mut changes, mut time_rows) = (0, 0);
                    for (k, ((plain_frame, frame), rows)) in
                        plain_frames.iter().zip(&frames).zip(&committed).enumerate()
                    {
                        let reference =
                            read_frame(plain_frame, 5, &mut plain_state).expect("连续读");
                        let read = read_frame(frame, 5, &mut state).expect("连续读");
                        let codes = &read.ajoc.bands_codes;
                        let stream: Vec<_> = read
                            .ajoc
                            .present
                            .iter()
                            .map(|&present| present.then_some(AjocBands::FULL.code()))
                            .collect();
                        let points = read_dry(&read.ajoc).points;
                        assert_eq!(points.len(), rows.points.len(), "{label} 第 {k} 帧");
                        for (ours, chosen) in points.iter().zip(&rows.points) {
                            assert_eq!(
                                subband_rows(ours, codes),
                                subband_rows(chosen, &stream),
                                "{label} 第 {k} 帧"
                            );
                        }
                        let reduced = codes
                            .iter()
                            .flatten()
                            .filter(|&&code| code != AjocBands::FULL.code())
                            .count();
                        assert_eq!(
                            record.reduced_objects.get(k),
                            Some(&reduced),
                            "{label} 第 {k} 帧"
                        );
                        assert_eq!(
                            Some(&read.ajoc.dry_bits),
                            record.dry_bits.get(k),
                            "{label} 第 {k} 帧"
                        );
                        if base.rate == RateControl::Fixed {
                            assert_eq!(
                                (
                                    &read.lfe,
                                    &read.core,
                                    &read.aspx,
                                    &read.core_oamd,
                                    &read.upmix_oamd,
                                    &read.ajoc.present
                                ),
                                (
                                    &reference.lfe,
                                    &reference.core,
                                    &reference.aspx,
                                    &reference.core_oamd,
                                    &reference.upmix_oamd,
                                    &reference.ajoc.present
                                ),
                                "{label} 第 {k} 帧"
                            );
                            for (ours, theirs) in
                                points.iter().zip(read_dry(&reference.ajoc).points)
                            {
                                assert_eq!(
                                    subband_rows(ours, codes),
                                    subband_rows(&theirs, &reference.ajoc.bands_codes),
                                    "{label} 第 {k} 帧"
                                );
                            }
                        }
                        if let Some(earlier) = continuous.last()
                            && !read.independent
                        {
                            changes += codes
                                .iter()
                                .zip(&earlier.ajoc.bands_codes)
                                .filter(|&(now, before)| {
                                    now.is_some() && before.is_some() && now != before
                                })
                                .count();
                        }
                        time_rows += read.ajoc.time_rows;
                        continuous.push(read);
                    }
                    assert!(
                        changes > 0 && time_rows > 0,
                        "{label}：{changes}、{time_rows}"
                    );
                    for (index, &entry) in record.iframes.iter().enumerate() {
                        let next = record
                            .iframes
                            .get(index.saturating_add(1))
                            .copied()
                            .unwrap_or(record.frames);
                        let mut cold = ReadState::default();
                        for k in entry..next {
                            let k = usize::try_from(k).expect("帧号");
                            let read = read_frame(frames.get(k).expect("帧"), 5, &mut cold)
                                .expect("从入口可读");
                            assert_eq!(
                                Some(&read),
                                continuous.get(k),
                                "{label} 从第 {entry} 帧起的第 {k} 帧"
                            );
                        }
                    }
                    let total = |bits: &[usize]| bits.iter().sum::<usize>();
                    match base.rate {
                        RateControl::Fixed => {
                            assert!(
                                total(&record.dry_bits) < total(&plain_record.dry_bits),
                                "{label}"
                            );
                        }
                        RateControl::Constant(rate) => {
                            for (k, frame) in frames.iter().enumerate() {
                                let k = u64::try_from(k).expect("帧号");
                                assert_eq!(Ok(frame.len()), rate.frame_bytes(k), "{label}");
                            }
                        }
                    }
                }
            }
        }

        /// 平滑的元数据区间从上一段参数窗的 QMF 历史起点到本段末尾（ADR-0017 第 3 条），区间内的事件指
        /// `first < t ≤ last`。一个数据点时第 k 帧的区间为 `[2048k − 3360, 2048k + 1311]`；两个数据点时前一半为
        /// `[2048k − 2336, 2048k + 287]`，后一半为 `[2048k − 1312, 2048k + 1311]`。对象 0 在采样 t 跳到右前，t 取
        /// 各区间两端及其外侧一个采样。
        #[test]
        fn smoothing_spans_reach_back_to_the_previous_segment_history() {
            let at = |k: i64, offset: i64| {
                k.checked_mul(2048)
                    .and_then(|start| start.checked_add(offset))
                    .expect("采样坐标很小")
            };
            for t in [7904_u64, 7905, 8479, 8480, 8928, 8929, 9503, 9504] {
                let mut objects = vec![fixed(LEFT_FRONT, 0.0), fixed(RIGHT_REAR, 0.0)];
                objects
                    .first_mut()
                    .expect("两个对象")
                    .position
                    .events
                    .push(Event {
                        sample: t,
                        duration: 0,
                        target: RoomPosition {
                            x: 1.0,
                            ..LEFT_FRONT
                        },
                    });
                let schedule = ObjectSchedule::new(&objects, GainRamps::Reject).expect("合法");
                let event = i64::try_from(t).expect("采样");
                for k in 3..=6 {
                    let one = [(at(k, -3360), at(k, 1311))];
                    let two = [(at(k, -2336), at(k, 287)), (at(k, -1312), at(k, 1311))];
                    for (second_slot, spans) in [(None, &one[..]), (Some(16), &two[..])] {
                        let expected: Vec<bool> = spans
                            .iter()
                            .map(|&(first, last)| !(first < event && event <= last))
                            .collect();
                        assert_eq!(
                            point_steadiness(&schedule, at(k, -736), second_slot, 20_000),
                            expected,
                            "t = {t}，第 {k} 帧，{second_slot:?}"
                        );
                    }
                }
            }
        }

        /// 时间平滑后的 dry 逐帧等于独立估计（ADR-0017 第 2、3 条）：从完整输入排出的各段二阶矩按场景事件判定的平稳性
        /// 送入同强度的平滑器，再按同一核心误差求解。对象 0 在左前与中置之间、对象 1 在中置，两者共用中置；对象 2 在
        /// 右后，于采样 5000 跳到右前。一个数据点取 n = 3，两个数据点取 n = 7。记录的平滑带数与独立估计相同；整帧没有
        /// 沿用前值时 dry 与不平滑时相同，有沿用的帧中至少一帧不同。恒定码率下，偏移为 0 和首个提高偏移的帧按该偏移的
        /// 独立估计核对，平滑状态与试写的候选无关。
        #[test]
        fn smoothed_rows_follow_an_independent_estimate() {
            let (objects, inputs) = shared_and_jumping();
            for (smoothing, data_points, second_slot) in [
                (3, AjocDataPoints::One, None),
                (7, AjocDataPoints::Two, Some(16)),
            ] {
                let parameters = AjocParameterCoding {
                    data_points,
                    smoothing,
                    ..AjocParameterCoding::DENSE
                };
                let fixed_rate = AjocConfig {
                    downmix: AjocDownmix::Dynamic,
                    parameters,
                    ..CONFIG
                };
                let estimate = |offset: u8| {
                    expected_frames(
                        &objects,
                        &inputs,
                        PARAMETER_WINDOW_OFFSET,
                        false,
                        |_, _| offset,
                        Estimation {
                            second_slot,
                            smoothing,
                            ..PLAIN
                        },
                    )
                };
                let base = estimate(0);
                let counts = &base.smoothed_bands;
                let (_, record, committed) = encode_with_dry(fixed_rate, &objects, &inputs);
                assert_eq!(&record.smoothed_bands, counts, "n = {smoothing}");
                let plain = AjocConfig {
                    parameters: AjocParameterCoding {
                        smoothing: 0,
                        ..parameters
                    },
                    ..fixed_rate
                };
                let (_, plain_record, plain_dry) = encode_with_dry(plain, &objects, &inputs);
                assert!(plain_record.smoothed_bands.iter().all(|&count| count == 0));
                let mut differs = 0;
                for (k, ((dry, plain), &count)) in committed
                    .iter()
                    .zip(&plain_dry)
                    .zip(&record.smoothed_bands)
                    .enumerate()
                {
                    assert_eq!(dry.points, base.rows(k), "n = {smoothing}，第 {k} 帧");
                    if count == 0 {
                        assert_eq!(dry, plain, "n = {smoothing}，第 {k} 帧");
                    } else if dry != plain {
                        differs += 1;
                    }
                }
                assert!(differs > 0, "n = {smoothing}");
                // 跨跳变的段只用本段（见上一个测试的区间）：一个数据点的第 2–4 帧整帧重置；两个数据点时第 2 帧后一半、
                // 第 3 帧两段重置，第 4 帧前一半的区间从 5856 起，照常平滑。
                let reset: &[usize] = if second_slot.is_some() {
                    &[3]
                } else {
                    &[2, 3, 4]
                };
                for &k in reset {
                    assert_eq!(
                        record.smoothed_bands.get(k),
                        Some(&0),
                        "n = {smoothing}，第 {k} 帧"
                    );
                }
                if second_slot.is_some() {
                    let count = |k: usize| *record.smoothed_bands.get(k).expect("帧");
                    assert!((1..=23).contains(&count(2)), "第 2 帧只有前一半平滑");
                    assert!(count(4) > 23, "第 4 帧两段都平滑");
                }
                // 768 kbps 下首帧和第 2、3 帧提高偏移，试写多个候选；之后偏移为 0 的帧仍等于固定量化的独立估计。
                let constant = AjocConfig {
                    rate: RateControl::Constant(ConstantBitRate::new(768_000).expect("合法码率")),
                    ..fixed_rate
                };
                let (_, cbr_record, cbr_dry) = encode_with_dry(constant, &objects, &inputs);
                assert_eq!(&cbr_record.smoothed_bands, counts, "n = {smoothing}");
                let offsets: Vec<u8> = cbr_record
                    .constant_rate
                    .iter()
                    .map(|frame| frame.scale_factor_offset)
                    .collect();
                let raised = *offsets
                    .iter()
                    .find(|&&offset| offset > 0)
                    .expect("有帧提高偏移");
                let raised_frames = estimate(raised);
                let mut checked = Vec::new();
                for (k, (dry, &offset)) in cbr_dry.iter().zip(&offsets).enumerate() {
                    let reference = match offset {
                        0 => &base,
                        offset if offset == raised => &raised_frames,
                        _ => continue,
                    };
                    assert_eq!(dry.points, reference.rows(k), "n = {smoothing}，第 {k} 帧");
                    checked.push(offset);
                }
                assert!(
                    checked.contains(&0) && checked.contains(&raised),
                    "{offsets:?}"
                );
                assert!(
                    offsets
                        .iter()
                        .skip_while(|&&offset| offset == 0)
                        .any(|&offset| offset == 0),
                    "提高偏移之后仍有偏移为 0 的帧：{offsets:?}"
                );
            }
        }

        /// 写去相关器时，wet 估计所用的对象二阶矩与 dry 一样先经平滑（ADR-0017 第 1、2 条）。沿用上一个测试的场景，
        /// 写一路去相关器，一个数据点取 n = 3，两个数据点取 n = 7。固定量化下逐帧的 dry、wet 行和记录的平滑带数都等于
        /// 独立估计；共用中置的两个对象有非零的 wet，且至少一帧的 wet 不同于不平滑时。
        #[test]
        fn smoothed_wet_rows_follow_the_smoothed_moments() {
            let (objects, inputs) = shared_and_jumping();
            for (smoothing, data_points, second_slot) in [
                (3, AjocDataPoints::One, None),
                (7, AjocDataPoints::Two, Some(16)),
            ] {
                let parameters = AjocParameterCoding {
                    data_points,
                    decorrelators: 1,
                    smoothing,
                    ..AjocParameterCoding::DENSE
                };
                let config = AjocConfig {
                    downmix: AjocDownmix::Dynamic,
                    parameters,
                    ..CONFIG
                };
                let expected = expected_frames(
                    &objects,
                    &inputs,
                    PARAMETER_WINDOW_OFFSET,
                    false,
                    |_, _| 0,
                    Estimation {
                        second_slot,
                        smoothing,
                        decorrelators: 1,
                    },
                );
                let (_, record, committed) = encode_with_dry(config, &objects, &inputs);
                assert_eq!(
                    record.smoothed_bands, expected.smoothed_bands,
                    "n = {smoothing}"
                );
                let plain = AjocConfig {
                    parameters: AjocParameterCoding {
                        smoothing: 0,
                        ..parameters
                    },
                    ..config
                };
                let (_, _, plain_dry) = encode_with_dry(plain, &objects, &inputs);
                assert_eq!(committed.len(), expected.parts.len());
                let mut differs = 0;
                for (k, (dry, plain)) in committed.iter().zip(&plain_dry).enumerate() {
                    assert_eq!(dry.points, expected.rows(k), "n = {smoothing}，第 {k} 帧");
                    assert_eq!(
                        Some(&dry.wet),
                        expected.wet.get(k),
                        "n = {smoothing}，第 {k} 帧"
                    );
                    if dry.wet != plain.wet {
                        differs += 1;
                    }
                }
                assert!(differs > 0, "n = {smoothing}");
                assert!(
                    committed
                        .iter()
                        .flat_map(|dry| dry.wet.iter().flatten())
                        .any(|row| !is_wet_silent(row)),
                    "n = {smoothing}"
                );
            }
        }

        /// 对象 0 在左前与中置之间、对象 1 在中置，两者共用中置；对象 2 在右后，于采样 5000 跳到右前。各 12000 个采样。
        fn shared_and_jumping() -> ([ObjectMetadata; 3], [Vec<f32>; 3]) {
            let mut jumping = fixed(RIGHT_REAR, 0.0);
            jumping.position.events.push(Event {
                sample: 5000,
                duration: 0,
                target: RoomPosition {
                    x: 1.0,
                    ..LEFT_FRONT
                },
            });
            let objects = [
                fixed(
                    RoomPosition {
                        x: -15.0 / 31.0,
                        ..LEFT_FRONT
                    },
                    0.0,
                ),
                fixed(
                    RoomPosition {
                        x: 0.0,
                        ..LEFT_FRONT
                    },
                    -3.0,
                ),
                jumping,
            ];
            let length = 12_000;
            let inputs = [
                pcm(length, 11, 997.0),
                pcm(length, 12, 1500.0),
                pcm(length, 13, 4500.0),
            ];
            (objects, inputs)
        }

        /// 固定增益的独占锚点按增益取值、不读二阶矩（ADR-0017 第 4 条）。五锚点开启平滑后，固定量化和 256 kbps CBR 的
        /// 码流与不平滑时逐字节相同，记录中仍有沿用前值的带。
        #[test]
        fn smoothing_leaves_fixed_anchors_unchanged() {
            let (objects, mut inputs) = anchors();
            for input in &mut inputs {
                input.truncate(10_240);
            }
            for rate in [
                RateControl::Fixed,
                RateControl::Constant(ConstantBitRate::new(256_000).expect("合法码率")),
            ] {
                for (smoothing, data_points) in
                    [(1, AjocDataPoints::One), (15, AjocDataPoints::Two)]
                {
                    let plain = AjocConfig {
                        downmix: AjocDownmix::Dynamic,
                        rate,
                        parameters: AjocParameterCoding {
                            data_points,
                            ..AjocParameterCoding::DENSE
                        },
                        ..CONFIG
                    };
                    let smoothed = AjocConfig {
                        parameters: AjocParameterCoding {
                            smoothing,
                            ..plain.parameters
                        },
                        ..plain
                    };
                    let (frames, record) = encode_with(smoothed, &objects, &inputs, 4096);
                    let (plain_frames, _) = encode_with(plain, &objects, &inputs, 4096);
                    assert_eq!(frames, plain_frames, "n = {smoothing}");
                    assert!(record.smoothed_bands.iter().any(|&count| count > 0));
                }
            }
        }

        /// 带数约简时，编码器每帧之后留作时间差分前值的 dry 行和带数，都与连续读端按各对象写出的带数还原的前值相同
        /// （ADR-0016 第 3、4 条）：约简的行按所选带数存放，带外为零点，缺席对象为 `None`。锚点写单带时，前值只有
        /// 第 0 带取原值，与按流的带数给出的行不同。
        #[test]
        fn reduced_previous_rows_follow_the_written_bands() {
            let (objects, inputs) = event5(true);
            for parameters in [
                AjocParameterCoding {
                    sparse: true,
                    absent_objects: true,
                    reduce_bands: true,
                    ..AjocParameterCoding::DENSE
                },
                AjocParameterCoding {
                    quantization: AjocQuantization::Coarse,
                    data_points: AjocDataPoints::Two,
                    reduce_bands: true,
                    ..AjocParameterCoding::DENSE
                },
            ] {
                let config = AjocConfig {
                    downmix: AjocDownmix::Dynamic,
                    aspx: true,
                    lfe: true,
                    parameters,
                    dependency: dependency(3, true, true),
                    ..CONFIG
                };
                let mut encoder = FiveChannelAjocEncoder::new(config, &objects).expect("配置合法");
                let mut chunks: Vec<_> = inputs.iter().map(|input| input.chunks(2048)).collect();
                let mut state = ReadState::default();
                let (mut frames, mut reduced) = (0_usize, 0_usize);
                loop {
                    let pieces: Vec<&[f32]> =
                        chunks.iter_mut().filter_map(Iterator::next).collect();
                    if pieces.is_empty() {
                        break;
                    }
                    for frame in encoder.push(&pieces).expect("应能编码") {
                        let read = read_frame(&frame, 5, &mut state).expect("连续读");
                        let codes: Vec<Option<u8>> = encoder
                            .previous_dry
                            .iter()
                            .zip(&encoder.previous_bands)
                            .map(|(row, bands)| row.as_ref().map(|_| bands.code()))
                            .collect();
                        assert_eq!(
                            (Some(&encoder.previous_dry), Some(&codes)),
                            (state.dry.as_ref(), state.bands.as_ref()),
                            "{parameters:?} 第 {frames} 帧"
                        );
                        reduced += read
                            .ajoc
                            .bands_codes
                            .iter()
                            .flatten()
                            .filter(|&&code| code != AjocBands::FULL.code())
                            .count();
                        frames += 1;
                    }
                }
                assert!(frames > 1 && reduced > 0, "{parameters:?}");
            }
        }

        /// 跨帧写法只用于动态核心；自动选带的登记档位要求逐帧入口，其余跨帧写法回退 23 带。
        #[test]
        fn frame_dependency_needs_the_dynamic_core() {
            let (objects, _) = anchors();
            assert_eq!(FrameDependency::default(), FrameDependency::NONE);
            for coding in [
                dependency(2, false, false),
                dependency(1, true, false),
                dependency(1, false, true),
            ] {
                let config = AjocConfig {
                    dependency: coding,
                    ..CONFIG
                };
                assert_eq!(
                    FiveChannelAjocEncoder::new(config, &objects).map(|_| ()),
                    Err(Error::FrameDependencyNeedsDynamicCore)
                );
                let dynamic = AjocConfig {
                    downmix: AjocDownmix::Dynamic,
                    ..config
                };
                assert!(FiveChannelAjocEncoder::new(dynamic, &objects).is_ok());
                for aspx in [false, true] {
                    let tier = AjocConfig {
                        aspx,
                        dependency: coding,
                        ..automatic(128_000)
                    };
                    assert_eq!(
                        written_bands(&tier, MAX_AJOC_OBJECTS),
                        Ok(AjocBands::FULL),
                        "{tier:?}"
                    );
                }
            }
        }
    }
}
