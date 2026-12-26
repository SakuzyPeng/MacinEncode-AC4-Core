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
//! `ajoc`、对话增强配置和 OAMD 的定时与动态数据，OAMD 公共数据在 TOC 中。开启 `ajoc-tables` 时可用。动态核心可按
//! ADR-0015 另写去相关器与 wet 子矩阵。
//! ADR-0009 的 M4-1 改用动态核心：同样的五路核心谱写进 SIMPLE 的 `var_channel_element`，后接五个固定在五点网格的
//! 核心对象的 OAMD；两份 OAMD 共用音频子流的帧标志。见 [`AjocDownmix`]。
//! 只写当前语法分支实际传输的字段，不提供开启其他工具的接口。
//!
//! 谱数据由 [`LongFrameSpectrum`] 给出，其中已是编码好的位，写帧时不查码表。
//!
//! 长度字段由子结构的实际长度得出：`audio_size` 和 `substream_size` 以字节计，`tools_metadata_size` 和
//! `drc_metadata_size` 以位计。各段先写进单独的 [`BitWriter`]，量出长度再拼接。出错时整帧作废。

#[cfg(feature = "ajoc-tables")]
use crate::ajoc::{
    AJOC_NUM_BANDS, AjocDiffCoding, AjocMatrix, AjocQuantization, FINE_DRY_ZERO, FINE_WET_ZERO,
    coded_index, frequency_bits, write_ajoc_huff_data,
};
#[cfg(feature = "ajoc-tables")]
use crate::aspx::{
    AspxEnvelope, AspxSettings, M4_2_ASPX_SETTINGS, write_aspx_config, write_aspx_data_1ch,
    write_aspx_data_2ch, write_companding_off,
};
use crate::bits::BitWriter;
use crate::error::{Error, Result};
#[cfg(feature = "ajoc-tables")]
use crate::oamd::{
    OamdBlock, OamdCoding, ObjectGain, ObjectPosition, ObjectProperties, ObjectTrim,
    write_coded_object_major_dyndata, write_coded_timing_data, write_lfe_dyndata,
};
use crate::oamd::{OamdFrame, write_oamd_common_data, write_oamd_substream};

mod core_layout;
pub use core_layout::AjocCoreLayout;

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

/// TOC 的码率信令（`TS103190-1:v1.4.1:4.3.3.2.3`、`TS103190-1:v1.4.1:4.3.3.2.4`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TocRate {
    /// `b_wait_frames = 0`：不声明码率。M1 至 M5 与固定量化都这样写。
    Unspecified,
    /// `b_wait_frames = 1`、`wait_frames = 0`：恒定码率，不写 `br_code`（ADR-0011 第 4 条）。
    Constant,
}

/// 逐候选写未填充的恒定码率帧时的帧长上限，容得下 TOC 和 8192 字节的子流。
#[cfg(feature = "ajoc-tables")]
const UNPADDED_FRAME_LIMIT_BYTES: usize = 2 * SUBSTREAM_PAYLOAD_LIMIT_BYTES;
/// `dialnorm_bits = 124`，即 −31 dBFS（`TS103190-1:v1.4.1:4.3.12.2.1`）。取值是 ADR-0003 第 5 条的工程选择。
const DIALNORM_BITS: u64 = 124;
/// M2 一帧可载的对象数（ADR-0004 第 1 条）。
pub const MAX_OBJECTS: usize = 2;

/// 5.1 的声道数。声道依次是 L、R、C、LFE、Ls、Rs，与 WAVE 的 5.1 声道顺序一致（ADR-0005 第 7 条）。
pub const FIVE_ONE_CHANNELS: usize = 6;

/// 静态核心一帧可上混的对象数：`n_fullband_upmix_signals_minus1` 不用扩展位（ADR-0008 第 1 条）。
pub const MAX_AJOC_OBJECTS: usize = 15;

/// 动态核心一帧可上混的全带对象数，即 ADR-0001 的 L4 预算（ADR-0018 第 1 条）。16 个起 TOC 写扩展位。
pub const MAX_DYNAMIC_AJOC_OBJECTS: usize = 20;

/// Dolby 20.1 码流实测的 `md_compat`，presentation 版本 1 的表 55 中为保留值（ADR-0009、ADR-0018 第 3 条）。
const OBSERVED_DOLBY_MD_COMPAT: u8 = 4;

/// presentation 的 `md_compat`（`TS103190-2:v1.3.1:6.3.2.2.3` 表 55，ADR-0018 第 3 条）。TOC、dac4 和 MIME codecs
/// 写同一值。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum MdCompat {
    /// 表 55 中能容纳该核心和重建对象数的最低等级，见 [`AjocCoreLayout::minimum_md_compat`]。
    /// DRP 4.3.0.19350 对五路等级 7 的 18–20 对象有声探针输出静音（ADR-0018）。
    #[default]
    Minimum,
    /// 指定等级，只用于动态核心。1、2、3、7 须不低于 [`Self::Minimum`] 的取值；4 在 v1.3.1 中为保留值，按 Dolby 码流的
    /// 写法只供实解对照。
    Level(u8),
}

impl MdCompat {
    /// 上混 `objects` 个全带对象时写出的值。
    ///
    /// # Errors
    ///
    /// - 静态核心指定等级：[`Error::MdCompatNeedsDynamicCore`]。
    /// - 指定的等级不可用：[`Error::UnsupportedMdCompat`]。
    #[cfg(feature = "ajoc-tables")]
    pub(crate) fn resolve(
        self,
        downmix: AjocDownmix,
        core_layout: AjocCoreLayout,
        objects: usize,
    ) -> Result<u8> {
        match self {
            Self::Minimum => core_layout.minimum_md_compat(objects),
            Self::Level(_) if downmix == AjocDownmix::Static => {
                Err(Error::MdCompatNeedsDynamicCore)
            }
            Self::Level(md_compat) => {
                check_md_compat(downmix, core_layout, objects, md_compat).map(|()| md_compat)
            }
        }
    }
}

/// 核对 TOC 与 MP4 组轨共用的兼容等级（TS103190-2:v1.3.1:6.3.2.2.3）。
fn check_md_compat(
    downmix: AjocDownmix,
    core_layout: AjocCoreLayout,
    objects: usize,
    md_compat: u8,
) -> Result<()> {
    let minimum = core_layout.minimum_for_stream(objects);
    let allowed = match (downmix, md_compat) {
        (AjocDownmix::Static, _) => md_compat == minimum,
        (AjocDownmix::Dynamic, OBSERVED_DOLBY_MD_COMPAT) => true,
        (AjocDownmix::Dynamic, 1 | 2 | 3 | 7) => md_compat >= minimum,
        (AjocDownmix::Dynamic, _) => false,
    };
    if allowed {
        Ok(())
    } else {
        Err(Error::UnsupportedMdCompat {
            md_compat,
            objects,
            minimum,
        })
    }
}

/// M3 静态核心的声道数，依次为 L、R、C、Ls、Rs，也是 dry 矩阵各列的顺序（ADR-0008 第 3 条）。
pub const AJOC_CORE_CHANNELS: usize = 5;

/// M3 每组 dry 参数的参数带数，即 `ajoc_num_bands_code = 0`（`TS103190-2:v1.3.1:6.3.6.2.3` 表 78）。
/// 也是表 78 的最大带数，[`AjocDryRow`] 按它留出存储。
pub const AJOC_PARAMETER_BANDS: usize = 23;

/// `ajoc_start_pos` 的最大值：5 位，即一帧 32 个 QMF 时隙的最后一个（`TS103190-2:v1.3.1:6.2.5.4`）。
#[cfg(feature = "ajoc-tables")]
const AJOC_MAX_START_SLOT: u8 = 31;

/// 一个对象一帧的 dry 参数：每路核心声道、每个参数带一个细量化索引 `mtx_dry_q`（0–100）。
/// 写较少的参数带时只用每行前 `AjocBands::count` 项，其余项为细量化零点 50（ADR-0012 第 2 条）。
pub type AjocDryRow<const N: usize = AJOC_CORE_CHANNELS> = [[u8; AJOC_PARAMETER_BANDS]; N];

/// `ajoc_num_decorr` 是 3 位字段，A-JOC 最多用 7 个去相关器（`TS103190-2:v1.3.1:6.2.5.1`、
/// `TS103190-2:v1.3.1:5.7.3.5`）。
pub const AJOC_MAX_DECORRELATORS: usize = 7;

/// 一个对象一帧的 wet 参数：每个去相关器、每个参数带一个细量化索引 `mtx_wet_q`（0–40）。只写前
/// `ajoc_num_decorr` 行、每行前 `AjocBands::count` 项，其余项为细量化零点 20（ADR-0015 第 2 条）。
pub type AjocWetRow = [[u8; AJOC_PARAMETER_BANDS]; AJOC_MAX_DECORRELATORS];

/// A-JOC 参数带数 `ajoc_num_bands`，取表 78 的八个值之一（`TS103190-2:v1.3.1:6.3.6.2.3`）。表 28 的对应列把
/// 64 个 QMF 子带映射到参数带（`TS103190-2:v1.3.1:5.7.3.1`）。一条流的所有对象、所有帧使用同一带数
/// （ADR-0012 第 2 条）。
#[cfg(feature = "ajoc-tables")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct AjocBands {
    /// `ajoc_num_bands_code`，也是 `AJOC_NUM_BANDS` 与 `AJOC_SUBBAND_BANDS` 的下标。
    code: u8,
}

#[cfg(feature = "ajoc-tables")]
impl AjocBands {
    /// ADR-0008 的 23 个参数带，`ajoc_num_bands_code = 0`。
    pub const FULL: Self = Self { code: 0 };

    /// 按参数带数构造。
    ///
    /// # Errors
    ///
    /// `bands` 不是 23、15、12、9、7、5、3、1 之一：[`Error::UnsupportedAjocBandCount`]。
    pub fn new(bands: usize) -> Result<Self> {
        AJOC_NUM_BANDS
            .iter()
            .position(|&count| count == bands)
            .and_then(|code| u8::try_from(code).ok())
            .map(|code| Self { code })
            .ok_or(Error::UnsupportedAjocBandCount { bands })
    }

    /// 参数带数。
    #[must_use]
    pub fn count(self) -> usize {
        *AJOC_NUM_BANDS
            .get(usize::from(self.code))
            .expect("码值来自表 78")
    }

    /// `ajoc_num_bands_code`。
    #[must_use]
    pub const fn code(self) -> u8 {
        self.code
    }

    /// 表 28 的对应列：各 QMF 子带所属的参数带。
    pub(crate) fn subband_bands(self) -> [u8; 64] {
        *crate::ajoc::AJOC_SUBBAND_BANDS
            .get(usize::from(self.code))
            .expect("码值来自表 78")
    }

    /// 表 78 中不多于本带数的各带数，从本带数起依次减少（ADR-0016 第 2 条）。
    fn not_more(self) -> impl Iterator<Item = Self> {
        (self.code..)
            .take_while(|&code| usize::from(code) < AJOC_NUM_BANDS.len())
            .map(|code| Self { code })
    }
}

/// 把按 `from` 带给出的一行改写成 `to` 带（ADR-0016 第 2 条）。两种带数按表 28 展开到 64 个 QMF 子带后逐子带相同时，
/// 给出 `to` 带的各项，其余项为 `zero`；否则为 `None`（`TS103190-2:v1.3.1:5.7.3.1`）。
#[cfg(feature = "ajoc-tables")]
pub(crate) fn regroup_bands(
    values: &[u8; AJOC_PARAMETER_BANDS],
    from: AjocBands,
    to: AjocBands,
    zero: u8,
) -> Option<[u8; AJOC_PARAMETER_BANDS]> {
    let mut regrouped = [None; AJOC_PARAMETER_BANDS];
    for (&source, &target) in from.subband_bands().iter().zip(&to.subband_bands()) {
        let value = *values.get(usize::from(source))?;
        if *regrouped.get_mut(usize::from(target))?.get_or_insert(value) != value {
            return None;
        }
    }
    let mut row = [zero; AJOC_PARAMETER_BANDS];
    // 表 28 的每个参数带至少含一个子带，所以 `to` 带内各项都已取值。
    for (value, regrouped) in row.iter_mut().zip(regrouped).take(to.count()) {
        *value = regrouped?;
    }
    Some(row)
}

#[cfg(feature = "ajoc-tables")]
impl Default for AjocBands {
    fn default() -> Self {
        Self::FULL
    }
}

/// 一帧上混对象的 dry 参数及其写法（ADR-0008 第 3 条，ADR-0012 第 2、3 条，ADR-0013 第 2 条，ADR-0014 第 2 条）。
/// `wet` 另给出去相关器与 wet 子矩阵，与 dry 共用带数、写法和数据点（ADR-0015 第 2 条）。`reduce_bands` 逐对象改写
/// 较少的带数，不改变解码结果（ADR-0016 第 2 条）。
#[cfg(feature = "ajoc-tables")]
#[derive(Debug, Clone, Copy)]
pub struct AjocDryMatrix<'a, const N: usize = AJOC_CORE_CHANNELS> {
    /// 按对象顺序的细量化 dry 索引，列数 N 与核心相同，顺序一致。只写每行前 `bands` 项，其余项须为 50。
    pub rows: &'a [AjocDryRow<N>],
    /// 所有对象共用的参数带数。
    pub bands: AjocBands,
    /// 允许稀疏矩阵：某对象省略零行能省出的位数多于掩码长度时，写 `ajoc_sparse_select = 1` 并省略这些行。
    pub sparse: bool,
    /// 逐对象的缺席标志，`None` 表示全部存在。缺席对象写 `ajoc_object_present = 0`，所写参数带内须全为 50；
    /// 何时缺席由调用方按前后帧决定（ADR-0012 第 3 条）。
    pub absent: Option<&'a [bool]>,
    /// 所有对象共用的量化方式 `ajoc_quant_select`。`rows` 仍按细量化索引给出；粗量化时所写参数带内的索引须为偶数，
    /// 写出其一半，即表 29 中反量化值相同的一级（ADR-0013 第 2 条）。
    pub quantization: AjocQuantization,
    /// 第二个数据点。`None` 时每帧只有 `rows` 一个数据点（ADR-0014 第 2 条）。
    pub second: Option<AjocSecondPoint<'a, N>>,
    /// 去相关器与 wet 子矩阵。`None` 时写 `ajoc_num_decorr = 0`，只有 dry 子矩阵（ADR-0015 第 2 条）。
    pub wet: Option<AjocWetMatrix<'a>>,
    /// 逐对象、逐帧的无损带数约简（ADR-0016 第 2 条）。开启时 `rows` 仍按 `bands` 给出；写帧器为每个存在的对象，在
    /// 表 78 不多于 `bands` 的带数中，取能逐子带不变地表示其各数据点各行、写出位数最少者，位数相同时取较少的带数，
    /// 并写出相应的 `ajoc_num_bands_code`。不能与 `wet` 同用。
    pub reduce_bands: bool,
}

/// 一帧的去相关器与 wet 子矩阵（ADR-0015 第 2 条）。每个去相关器都写 `ajoc_decorr_enable = 1`；带数、量化方式、
/// 稀疏掩码和缺席标志与 dry 共用，量化方式按 [`AjocDryMatrix::quantization`]。
#[cfg(feature = "ajoc-tables")]
#[derive(Debug, Clone, Copy)]
pub struct AjocWetMatrix<'a> {
    /// `ajoc_num_decorr`，1–7。
    pub decorrelators: u8,
    /// 第一个数据点按对象顺序的 wet 行，以细量化索引表示。粗量化时所写各项须为偶数。
    pub rows: &'a [AjocWetRow],
    /// 第二个数据点的 wet 行，须与 [`AjocDryMatrix::second`] 同时给出。
    pub second: Option<&'a [AjocWetRow]>,
}

/// 依赖帧的时间差分前值（ADR-0012 第 4 条，ADR-0015 第 3 条）：逐对象为解码端上一帧最后一个数据点还原的索引，以细量化
/// 索引表示，`None` 表示该对象上一帧缺席，只用频率差分。`wet` 为 `None` 时 wet 行只用频率差分。量化方式整条流不变，
/// 前值与本帧同一量化方式（ADR-0013 第 2 条）。
#[cfg(feature = "ajoc-tables")]
#[derive(Debug, Clone, Copy)]
pub(crate) struct AjocPrevious<'a, const N: usize = AJOC_CORE_CHANNELS> {
    pub(crate) dry: &'a [Option<AjocDryRow<N>>],
    pub(crate) wet: Option<&'a [Option<AjocWetRow>]>,
    /// 上一帧各对象写出的带数，前值的行按此带数给出，带外为零点（ADR-0016 第 3、4 条）。`None` 表示都是本帧的
    /// [`AjocDryMatrix::bands`]。对象本帧的带数与上一帧不同时只用频率差分。
    pub(crate) bands: Option<&'a [AjocBands]>,
}

/// 实际写出的 dry 与 wet 码字位数，含依赖帧各行的 `diff_type`，不含 `ajoc_ctrl_info` 和 `ajoc_b_nodt` 等控制字段
/// （ADR-0012 第 6 条的记录口径，ADR-0015 第 5 条）。
#[cfg(all(feature = "spec-tables", feature = "ajoc-tables"))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct AjocParameterBits {
    pub(crate) dry: usize,
    pub(crate) wet: usize,
}

/// 一帧的第二个数据点（ADR-0014 第 2 条）：从时隙 `start` 起一步切换为 `rows`。参数带数、量化方式、稀疏掩码和
/// 缺席标志在 `ajoc_ctrl_info()` 中逐对象只写一次，两个数据点共用，所以 `rows` 的写法要求与第一个数据点相同。
#[cfg(feature = "ajoc-tables")]
#[derive(Debug, Clone, Copy)]
pub struct AjocSecondPoint<'a, const N: usize = AJOC_CORE_CHANNELS> {
    /// `ajoc_start_pos`：须大于第一个数据点的起始时隙且不超过 31。
    pub start: u8,
    /// 与第一个数据点同序的各对象 dry 索引，以细量化索引表示。
    pub rows: &'a [AjocDryRow<N>],
}

#[cfg(feature = "ajoc-tables")]
impl<'a, const N: usize> AjocDryMatrix<'a, N> {
    /// ADR-0008 的写法：23 个参数带、稠密矩阵、细量化，全部对象存在，每帧一个数据点，不约简带数。
    #[must_use]
    pub const fn dense(rows: &'a [AjocDryRow<N>]) -> Self {
        Self {
            rows,
            bands: AjocBands::FULL,
            sparse: false,
            absent: None,
            quantization: AjocQuantization::Fine,
            second: None,
            wet: None,
            reduce_bands: false,
        }
    }

    /// 按 `ajoc_data()` 的顺序给出各数据点的 dry 行：先是 `rows`，有第二个数据点时再是它的行。
    fn points(&self) -> impl Iterator<Item = &'a [AjocDryRow<N>]> {
        core::iter::once(self.rows).chain(self.second.map(|second| second.rows))
    }

    /// `ajoc_num_decorr`：没有 wet 子矩阵时为 0。
    fn decorrelators(&self) -> usize {
        self.wet.map_or(0, |wet| usize::from(wet.decorrelators))
    }

    /// 第 `point` 个数据点的 wet 行；没有 wet 子矩阵时为 `None`。`plan` 已核对两个数据点同时给出。
    fn wet_point(&self, point: usize) -> Option<&'a [AjocWetRow]> {
        let wet = self.wet?;
        if point == 0 {
            Some(wet.rows)
        } else {
            wet.second
        }
    }

    /// 逐对象的写法。先核对缺席标志和第二个数据点的个数、所写参数带之外的项、粗量化可表示的索引和缺席对象的参数，
    /// 再按码长决定是否用稀疏矩阵。一行在所写参数带内全为零点（dry 为 50，wet 为 20）时是零行，同一矩阵的几个零行
    /// 码长相同。稀疏掩码由两个数据点共用，所以只有每个数据点都是零行的那一路才能省略（ADR-0014 第 2 条）。
    /// wet 行同样核对，并与 dry 行一起计入稀疏矩阵的节省（ADR-0015 第 2 条）。
    fn plan(&self, previous: Option<AjocPrevious<'_, N>>) -> Result<Vec<ObjectCoding<N>>> {
        let objects = self.rows.len();
        if let Some(second) = self.second
            && second.rows.len() != objects
        {
            return Err(Error::AjocSecondPointMismatch {
                objects,
                rows: second.rows.len(),
            });
        }
        if let Some(wet) = self.wet {
            if self.reduce_bands {
                return Err(Error::AjocBandReductionWithDecorrelators);
            }
            if !(1..=AJOC_MAX_DECORRELATORS).contains(&usize::from(wet.decorrelators)) {
                return Err(Error::UnsupportedDecorrelatorCount {
                    decorrelators: wet.decorrelators,
                    max: AJOC_MAX_DECORRELATORS,
                });
            }
            if wet.second.is_some() != self.second.is_some() {
                return Err(Error::AjocWetPointMismatch {
                    dry_points: if self.second.is_some() { 2 } else { 1 },
                    wet_points: if wet.second.is_some() { 2 } else { 1 },
                });
            }
            for (point, rows) in core::iter::once(wet.rows).chain(wet.second).enumerate() {
                if rows.len() != objects {
                    return Err(Error::AjocWetRowsMismatch {
                        point,
                        objects,
                        rows: rows.len(),
                    });
                }
            }
        }
        if let Some(flags) = self.absent
            && flags.len() != objects
        {
            return Err(Error::AjocAbsentFlagsMismatch {
                objects,
                flags: flags.len(),
            });
        }
        if let Some(previous) = previous {
            for references in core::iter::once(previous.dry.len())
                .chain(previous.wet.map(<[_]>::len))
                .chain(previous.bands.map(<[_]>::len))
            {
                if references != objects {
                    return Err(Error::AjocTimeReferenceMismatch {
                        objects,
                        references,
                    });
                }
            }
        }
        let bands = self.bands.count();
        let decorrelators = self.decorrelators();
        // 零行的码值是中点 (nquant − 1) / 2：细量化 50，粗量化 25。两种量化的 F0 中点、DF(0) 和 DT(0) 都只占一位，
        // 零行用时间差分也无法更短。第一个数据点在 ajoc_b_nodt = 0 时须逐行写 diff_type，前帧缺席的对象同样如此；
        // b_dfonly 只用于第 0 个数据点，第二个数据点总写 diff_type（TS103190-2:v1.3.1:6.2.5.3）。
        let diff_type_bits = usize::from(previous.is_some());
        let zero_row_bits = |matrix: AjocMatrix, zero: u8, bands: usize| -> Result<usize> {
            let zero_code = coded_index(zero, self.quantization).expect("零点 50、20 为偶数");
            let zero_row = [zero_code; AJOC_PARAMETER_BANDS];
            let frequency = frequency_bits(
                matrix,
                self.quantization,
                zero_row.get(..bands).expect("带数不超过 23"),
            )?;
            Ok(frequency
                .saturating_add(diff_type_bits)
                .saturating_add(self.second.map_or(0, |_| frequency.saturating_add(1))))
        };
        // 候选带数及其 dry、wet 零行的码长。不约简时只有流的带数（ADR-0016 第 2 条）。
        let candidates = self
            .bands
            .not_more()
            .take(if self.reduce_bands {
                AJOC_NUM_BANDS.len()
            } else {
                1
            })
            .map(|candidate| {
                let count = candidate.count();
                Ok((
                    candidate,
                    zero_row_bits(AjocMatrix::Dry, FINE_DRY_ZERO, count)?,
                    zero_row_bits(AjocMatrix::Wet, FINE_WET_ZERO, count)?,
                ))
            })
            .collect::<Result<Vec<_>>>()?;
        let mut coding = Vec::with_capacity(objects);
        for object in 0..objects {
            let mut zero = [true; N];
            // 第一个有非零行的数据点，用于报告缺席对象的参数。
            let mut active_point = None;
            for (point, rows) in self.points().enumerate() {
                let row = rows.get(object).expect("plan 已核对各数据点的对象数");
                for (channel, (values, zero)) in row.iter().zip(&mut zero).enumerate() {
                    let (written, unused) = values.split_at_checked(bands).expect("带数不超过 23");
                    if let Some(band) = unused.iter().position(|&q| q != FINE_DRY_ZERO) {
                        return Err(Error::AjocUnusedBandNotZero {
                            point,
                            object,
                            channel,
                            band: bands.saturating_add(band),
                        });
                    }
                    if let Some((band, &index)) = written
                        .iter()
                        .enumerate()
                        .find(|&(_, &q)| coded_index(q, self.quantization).is_none())
                    {
                        return Err(Error::AjocIndexNotCoarse {
                            point,
                            object,
                            channel,
                            band,
                            index,
                        });
                    }
                    if !written.iter().all(|&q| q == FINE_DRY_ZERO) {
                        *zero = false;
                        active_point.get_or_insert(point);
                    }
                }
            }
            let mut wet_zero = [true; AJOC_MAX_DECORRELATORS];
            for point in 0..self.second.map_or(1, |_| 2) {
                let Some(rows) = self.wet_point(point) else {
                    break;
                };
                let row = rows.get(object).expect("plan 已核对 wet 行的对象数");
                for (decorrelator, (values, zero)) in row.iter().zip(&mut wet_zero).enumerate() {
                    let used = if decorrelator < decorrelators {
                        bands
                    } else {
                        0
                    };
                    let (written, unused) = values.split_at_checked(used).expect("带数不超过 23");
                    if let Some(band) = unused.iter().position(|&q| q != FINE_WET_ZERO) {
                        return Err(Error::AjocUnusedWetNotZero {
                            point,
                            object,
                            decorrelator,
                            band: used.saturating_add(band),
                        });
                    }
                    if let Some((band, &index)) = written
                        .iter()
                        .enumerate()
                        .find(|&(_, &q)| coded_index(q, self.quantization).is_none())
                    {
                        return Err(Error::AjocWetIndexNotCoarse {
                            point,
                            object,
                            decorrelator,
                            band,
                            index,
                        });
                    }
                    if !written.iter().all(|&q| q == FINE_WET_ZERO) {
                        *zero = false;
                        active_point =
                            Some(active_point.map_or(point, |first: usize| first.min(point)));
                    }
                }
            }
            let absent = self
                .absent
                .and_then(|flags| flags.get(object))
                .is_some_and(|&flag| flag);
            if absent {
                if let Some(point) = active_point {
                    return Err(Error::AjocAbsentObjectNotSilent { point, object });
                }
                coding.push(ObjectCoding::Absent);
                continue;
            }
            // 每个零行在各数据点共省一行的零行码长，稀疏矩阵另写每路一个 ajoc_mix_mtx_dry_present 和每个去相关器一个
            // ajoc_mix_mtx_wet_present（各去相关器都已启用）。零行在任何带数下都是零行，码长随带数而变。
            let zero_rows = |zero: &[bool]| zero.iter().filter(|&&zero| zero).count();
            let wet_zero = wet_zero.get(..decorrelators).expect("至多 7 个去相关器");
            let mask_bits = N.saturating_add(decorrelators);
            let mask = |dry_zero_row_bits: usize, wet_zero_row_bits: usize| {
                let saved = zero_rows(&zero)
                    .saturating_mul(dry_zero_row_bits)
                    .saturating_add(zero_rows(wet_zero).saturating_mul(wet_zero_row_bits));
                (self.sparse && saved > mask_bits).then(|| AjocMask {
                    dry: zero.map(|zero| !zero),
                    wet: core::array::from_fn(|decorrelator| {
                        wet_zero.get(decorrelator).is_some_and(|&zero| !zero)
                    }),
                })
            };
            // 只有一个可表示的带数时直接取用；否则逐个计位，取最少者。候选按带数递减排列，位数相同时取后者，
            // 即较少的带数（ADR-0016 第 2 条）。
            let mut representable = candidates
                .iter()
                .filter(|&&(candidate, ..)| self.represents(object, candidate))
                .peekable();
            let &(first, dry_bits, wet_bits) = representable.next().expect("流的带数总能表示");
            let mut chosen = ObjectCoding::Present {
                bands: first,
                mask: mask(dry_bits, wet_bits),
            };
            if representable.peek().is_some() {
                let mut least = usize::MAX;
                for &(candidate, dry_bits, wet_bits) in
                    core::iter::once(&(first, dry_bits, wet_bits)).chain(representable)
                {
                    let candidate_mask = mask(dry_bits, wet_bits);
                    let mut bits = candidate_mask.map_or(0, |_| mask_bits);
                    self.for_each_object_row(
                        object,
                        candidate,
                        candidate_mask,
                        previous,
                        |matrix, values, coding| {
                            let row = crate::ajoc::huff_data_bits(
                                matrix,
                                self.quantization,
                                values,
                                coding,
                            )?;
                            bits = bits.saturating_add(row);
                            Ok(())
                        },
                    )?;
                    if bits <= least {
                        least = bits;
                        chosen = ObjectCoding::Present {
                            bands: candidate,
                            mask: candidate_mask,
                        };
                    }
                }
            }
            coding.push(chosen);
        }
        Ok(coding)
    }

    /// 实际写出的 dry 与 wet 码字的位数（[`AjocParameterBits`]）。`previous` 同 [`FrameLinks::previous`]，I 帧取 `None`。
    ///
    /// # Errors
    ///
    /// 同 [`write_dynamic_ajoc_frame`] 中与 A-JOC 参数有关的错误，以及前值对象数不符时的
    /// [`Error::AjocTimeReferenceMismatch`]。
    #[cfg(feature = "spec-tables")]
    pub(crate) fn parameter_bits(
        &self,
        previous: Option<AjocPrevious<'_, N>>,
    ) -> Result<AjocParameterBits> {
        let mut bits = AjocParameterBits::default();
        let plan = self.plan(previous)?;
        self.for_each_row(&plan, previous, |matrix, values, coding| {
            let row = crate::ajoc::huff_data_bits(matrix, self.quantization, values, coding)?;
            let total = match matrix {
                AjocMatrix::Dry => &mut bits.dry,
                AjocMatrix::Wet => &mut bits.wet,
            };
            *total = total.saturating_add(row);
            Ok(())
        })?;
        Ok(bits)
    }

    /// 各对象写出的带数，缺席对象为 `None`（ADR-0016 第 4 条）。`previous` 同 [`Self::parameter_bits`]。编码器据此把
    /// 下一帧的前值换成解码端的带布局。
    ///
    /// # Errors
    ///
    /// 同 [`Self::parameter_bits`]。
    #[cfg(feature = "spec-tables")]
    pub(crate) fn object_bands(
        &self,
        previous: Option<AjocPrevious<'_, N>>,
    ) -> Result<Vec<Option<AjocBands>>> {
        Ok(self
            .plan(previous)?
            .into_iter()
            .map(|coding| match coding {
                ObjectCoding::Absent => None,
                ObjectCoding::Present { bands, .. } => Some(bands),
            })
            .collect())
    }

    /// 只给出 dry 前值时的 dry 码字位数，供测试按 ADR-0012 第 6 条的口径核对。
    #[cfg(all(test, feature = "spec-tables"))]
    pub(crate) fn dry_bits(&self, previous: Option<&[Option<AjocDryRow<N>>]>) -> Result<usize> {
        self.parameter_bits(previous.map(|dry| AjocPrevious {
            dry,
            wet: None,
            bands: None,
        }))
        .map(|bits| bits.dry)
    }

    /// 按 `ajoc_data()` 的顺序遍历写出的各行：逐对象、逐数据点先写各路 dry，再写各去相关器的 wet，给出所属矩阵、
    /// 所写带内的码值 `mtx_dry_q` 或 `mtx_wet_q` 和差分方式（ADR-0012 第 3、4 条，ADR-0014 第 3 条，ADR-0015 第 3 条）。
    ///
    /// 第一个数据点没有前值时为 `b_dfonly` 的隐式频率差分；给出前值时各行写 `diff_type`，对象上一帧存在、且以本帧的
    /// 带数写出时与前值比较码长，否则只用频率差分（ADR-0016 第 3 条）。前值与本帧的量化方式相同
    /// （[`FrameLinks::previous`]），按同一方式换算码值；粗量化下前值有奇数索引时无法换算，该行只用频率差分
    /// （ADR-0013 第 2 条）。没有 wet 前值时 wet 行只用频率差分。
    ///
    /// 第二个数据点总写 `diff_type`。`ajoc_b_nodt = 1` 时按 ADR-0007 第 3 条的保守读法只用频率差分；依赖帧写
    /// `ajoc_b_nodt = 0` 时，与同一帧第一个数据点的同一行比较码长（`TS103190-2:v1.3.1:5.7.3.2` 伪代码 16）。
    fn for_each_row(
        &self,
        plan: &[ObjectCoding<N>],
        previous: Option<AjocPrevious<'_, N>>,
        mut visit: impl FnMut(AjocMatrix, &[u8], AjocDiffCoding<'_>) -> Result<()>,
    ) -> Result<()> {
        for (object, coding) in plan.iter().enumerate() {
            if let ObjectCoding::Present { bands, mask } = *coding {
                self.for_each_object_row(object, bands, mask, previous, &mut visit)?;
            }
        }
        Ok(())
    }

    /// [`Self::for_each_row`] 中一个存在对象的各行。`bands` 是该对象写出的带数，各行按表 28 从流的带数改写过来
    /// （ADR-0016 第 2 条）；`mask` 为 `Some` 时只给出掩码为真的行。plan 选带数时也按此计位，与写出的位串一致。
    fn for_each_object_row(
        &self,
        object: usize,
        bands: AjocBands,
        mask: Option<AjocMask<N>>,
        previous: Option<AjocPrevious<'_, N>>,
        mut visit: impl FnMut(AjocMatrix, &[u8], AjocDiffCoding<'_>) -> Result<()>,
    ) -> Result<()> {
        let count = bands.count();
        let decorrelators = self.decorrelators();
        // plan 已核对所写各项能用本帧的量化方式表示，各行也能改写成 bands 带。
        let coded = |values: &[u8; AJOC_PARAMETER_BANDS]| -> Option<[u8; AJOC_PARAMETER_BANDS]> {
            let mut codes = [0; AJOC_PARAMETER_BANDS];
            for (code, &index) in codes.iter_mut().zip(values.get(..count)?) {
                *code = coded_index(index, self.quantization)?;
            }
            Some(codes)
        };
        // 本帧的行按流的带数给出，带数未约简时原样使用。
        let regrouped = |values: &[u8; AJOC_PARAMETER_BANDS], zero: u8| {
            if bands == self.bands {
                coded(values)
            } else {
                coded(&regroup_bands(values, self.bands, bands, zero)?)
            }
        };
        // 一行的差分方式：第 0 个数据点以上一帧为前值，其后的数据点以本帧第一个数据点为前值。
        let choose = |point: usize,
                      dependent: bool,
                      earlier: Option<[u8; AJOC_PARAMETER_BANDS]>,
                      visit: &mut dyn FnMut(AjocDiffCoding<'_>) -> Result<()>|
         -> Result<()> {
            match (point, dependent, &earlier) {
                (0, false, _) => visit(AjocDiffCoding::ImplicitFrequency),
                (_, false, _) | (_, true, None) => visit(AjocDiffCoding::Frequency),
                (_, true, Some(earlier)) => visit(AjocDiffCoding::Cheaper {
                    reference: earlier.get(..count).expect("带数不超过 23"),
                    reference_quantization: self.quantization,
                }),
            }
        };
        let dependent = previous.is_some();
        // 前值按上一帧写出的带数给出，只有与本帧带数相同时才能做时间差分（伪代码 16 按参数带序号相加）。
        let previous = previous.filter(|previous| {
            previous.bands.map_or(self.bands, |all| {
                *all.get(object).expect("plan 已核对前值的对象数")
            }) == bands
        });
        let first = self.rows.get(object).expect("plan 已核对对象数");
        let first_wet = self.wet_point(0).and_then(|rows| rows.get(object));
        for (point, rows) in self.points().enumerate() {
            let row = rows.get(object).expect("plan 已核对各数据点的对象数");
            for (channel, values) in row.iter().enumerate() {
                if !mask.is_none_or(|mask| mask.dry.get(channel).is_some_and(|&present| present)) {
                    continue;
                }
                let codes = regrouped(values, FINE_DRY_ZERO).expect("plan 已核对所写带的码值");
                let values = codes.get(..count).expect("带数不超过 23");
                let earlier = if point == 0 {
                    previous
                        .and_then(|previous| previous.dry.get(object)?.as_ref())
                        .and_then(|earlier| coded(earlier.get(channel).expect("列序已核对")))
                } else {
                    // 依赖帧的第二个数据点以本帧第一个数据点为前值，它总能用本帧的量化方式和带数表示。
                    regrouped(first.get(channel).expect("列序已核对"), FINE_DRY_ZERO)
                };
                choose(point, dependent, earlier, &mut |coding| {
                    visit(AjocMatrix::Dry, values, coding)
                })?;
            }
            let Some(row) = self.wet_point(point).and_then(|rows| rows.get(object)) else {
                continue;
            };
            for (decorrelator, values) in row.iter().enumerate().take(decorrelators) {
                if !mask
                    .is_none_or(|mask| mask.wet.get(decorrelator).is_some_and(|&present| present))
                {
                    continue;
                }
                let codes = regrouped(values, FINE_WET_ZERO).expect("plan 已核对所写带的码值");
                let values = codes.get(..count).expect("带数不超过 23");
                let earlier = if point == 0 {
                    previous
                        .and_then(|previous| previous.wet?.get(object)?.as_ref())
                        .and_then(|earlier| coded(earlier.get(decorrelator).expect("七行")))
                } else {
                    first_wet.and_then(|first| {
                        regrouped(first.get(decorrelator).expect("七行"), FINE_WET_ZERO)
                    })
                };
                choose(point, dependent, earlier, &mut |coding| {
                    visit(AjocMatrix::Wet, values, coding)
                })?;
            }
        }
        Ok(())
    }

    /// 第 `object` 个对象各数据点的 dry 与 wet 行能否改写成 `bands` 带（ADR-0016 第 2 条）。
    fn represents(&self, object: usize, bands: AjocBands) -> bool {
        if bands == self.bands {
            return true;
        }
        let fits = |values: &[u8; AJOC_PARAMETER_BANDS], zero: u8| {
            regroup_bands(values, self.bands, bands, zero).is_some()
        };
        let dry = self.points().all(|rows| {
            rows.get(object)
                .is_some_and(|row| row.iter().all(|values| fits(values, FINE_DRY_ZERO)))
        });
        let wet = (0..2).map_while(|point| self.wet_point(point)).all(|rows| {
            rows.get(object)
                .is_some_and(|row| row.iter().all(|values| fits(values, FINE_WET_ZERO)))
        });
        dry && wet
    }
}

/// 一帧的跨帧写法（ADR-0012 第 4、5 条），供编码器写依赖帧。公开的写帧器都用 [`FrameLinks::NONE`]。
#[cfg(feature = "ajoc-tables")]
#[derive(Debug, Clone, Copy)]
pub(crate) struct FrameLinks<'a, const N: usize = AJOC_CORE_CHANNELS> {
    /// 请求随机访问入口：两份 OAMD 都能从帧首独立建立状态时写 I 帧，否则写依赖帧。不请求时总写依赖帧。
    pub(crate) entry: bool,
    /// 依赖帧的时间差分前值（[`AjocPrevious`]）。给出时依赖帧写 `ajoc_b_nodt = 0`；I 帧不用
    /// （`TS103190-2:v1.3.1:6.3.6.3.1`、`TS103190-2:v1.3.1:5.7.3.2`）。
    pub(crate) previous: Option<AjocPrevious<'a, N>>,
    /// 动态核心 OAMD 的写法。静态核心没有这一份 OAMD。
    pub(crate) core_oamd: OamdCoding<'a>,
    /// 上混 OAMD 的写法。
    pub(crate) upmix_oamd: OamdCoding<'a>,
}

#[cfg(feature = "ajoc-tables")]
impl<const N: usize> FrameLinks<'_, N> {
    /// M7-1 及以前的写法：每帧请求入口，只有 OAMD 需要前值的帧写作依赖帧；A-JOC 参数只用频率差分，
    /// 两份 OAMD 写出全部块且不复用。
    pub(crate) const NONE: Self = Self {
        entry: true,
        previous: None,
        core_oamd: OamdCoding::Explicit,
        upmix_oamd: OamdCoding::Explicit,
    };
}

/// 本帧是否写作 I 帧：请求了入口，且上混 OAMD 能从帧首独立建立状态。动态核心的 OAMD 每帧都在帧首以绝对块建立
/// （ADR-0009 第 2 条），所以不影响结果。
#[cfg(feature = "ajoc-tables")]
pub(crate) fn writes_iframe(entry: bool, oamd: &OamdFrame) -> bool {
    entry && oamd.is_independent()
}

/// 一个上混对象在本帧的写法。
#[cfg(feature = "ajoc-tables")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ObjectCoding<const N: usize> {
    /// `ajoc_object_present = 0`，不写参数。
    Absent,
    /// 对象存在，以 `bands` 带写出（ADR-0016 第 2 条）。`mask` 为 `Some` 时写 `ajoc_sparse_select = 1` 和掩码，只写掩码
    /// 为真的行；`None` 时写稠密矩阵的全部各行。
    Present {
        bands: AjocBands,
        mask: Option<AjocMask<N>>,
    },
}

/// 稀疏矩阵的掩码：各路的 `ajoc_mix_mtx_dry_present` 和各去相关器的 `ajoc_mix_mtx_wet_present`。
/// `wet` 只有前 `ajoc_num_decorr` 项有意义。
#[cfg(feature = "ajoc-tables")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct AjocMask<const N: usize> {
    dry: [bool; N],
    wet: [bool; AJOC_MAX_DECORRELATORS],
}

/// A-JOC 核心的组织方式，即 `ac4_substream_info_ajoc` 的 `b_static_dmx`（`TS103190-2:v1.3.1:6.2.1.9`）。
///
/// 静态核心固定为五路。动态核心和 dry 矩阵都按 [`AjocCoreLayout::positions`] 的列序写入。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AjocDownmix {
    /// ADR-0008 的静态 5.0 核心：`5_X_channel_element`，核心没有 OAMD。
    Static,
    /// 动态核心：各对象固定在所选布局的位置上，增益 0 dB。核心谱写入
    /// `var_channel_element`，每帧在采样 0 写一个零时长斜坡的绝对块，逐对象关闭 trim。
    Dynamic,
}

impl AjocDownmix {
    /// 一帧可上混的全带对象数：静态核心为 [`MAX_AJOC_OBJECTS`]，动态核心为 [`MAX_DYNAMIC_AJOC_OBJECTS`]
    /// （ADR-0008 第 1 条、ADR-0018 第 1 条）。
    #[must_use]
    pub const fn max_objects(self) -> usize {
        match self {
            Self::Static => MAX_AJOC_OBJECTS,
            Self::Dynamic => MAX_DYNAMIC_AJOC_OBJECTS,
        }
    }
}

/// 动态核心五个对象的标准精度坐标码，依次为 L、R、C、后左、后右（ADR-0009 第 2 条）。
/// 后两点取 Dolby 五点核心样本读回的后角坐标；下混声像仍按 ADR-0008 第 5 条把 Ls、Rs 放在 `Y = 31`。
pub const DYNAMIC_CORE_POSITIONS: [(u8, u8, i8); AJOC_CORE_CHANNELS] =
    [(0, 0, 0), (62, 0, 0), (31, 0, 0), (0, 62, 0), (62, 62, 0)];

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
    /// ADR-0008、ADR-0009：一个载五路核心和上混对象的 A-JOC 子流，静态核心至多 15 个对象，动态核心至多 20 个
    /// （ADR-0018 第 1 条）。`independent` 即 `b_iframe_global`。`lfe` 即 `b_lfe`，只用于 ADR-0010 的动态核心。
    /// `md_compat` 是 presentation 的兼容等级，写 TOC 时按 ADR-0018 第 3 条核对。
    Ajoc {
        downmix: AjocDownmix,
        core_layout: AjocCoreLayout,
        objects: usize,
        independent: bool,
        lfe: bool,
        md_compat: u8,
    },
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

/// `audio_data_ajoc` 的内容（ADR-0008 第 3 条、ADR-0009 第 2 条）。
#[cfg(feature = "ajoc-tables")]
#[derive(Debug, Clone, Copy)]
struct AjocContent<'a, const N: usize = AJOC_CORE_CHANNELS> {
    core: &'a [LongFrameSpectrum; N],
    /// 动态核心的 OAMD；静态核心为 `None`。
    core_oamd: Option<&'a OamdFrame>,
    dry: AjocDryMatrix<'a, N>,
    oamd: &'a OamdFrame,
    /// 音频子流的 `b_iframe = b_audio_ndot`，两份 OAMD 共用（`TS103190-2:v1.3.1:6.2.3.4`）。
    iframe: bool,
    /// 动态核心改用 A-SPX 时的逐路数据；SIMPLE 为 `None`。
    aspx: Option<AspxCore<'a, N>>,
    /// ADR-0010 动态核心的独立 LFE；没有 LFE 或静态核心时为 `None`。
    lfe: Option<&'a LongFrameSpectrum>,
    /// dry 时间差分与两份 OAMD 的写法（ADR-0012 第 4、5 条）。I 帧不带时间差分前值，入口请求在此不再使用。
    links: FrameLinks<'a, N>,
}

/// 动态核心的 A-SPX 数据：每列一组量化值，以及配置写法（ADR-0009 第 3 条）。
#[cfg(feature = "ajoc-tables")]
#[derive(Debug, Clone, Copy)]
struct AspxCore<'a, const N: usize = AJOC_CORE_CHANNELS> {
    envelopes: &'a [AspxEnvelope; N],
    settings: &'a AspxSettings,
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
    /// 全带 ASF 的 sf_info 与 sf_data 位数。长块与 max_sfb 占 7 位，
    /// reference_scale_factor 与 b_snf_data_exists 占 9 位，见 write_sf_info 和 write_sf_data。
    #[cfg(all(feature = "spec-tables", feature = "ajoc-tables"))]
    pub(crate) fn fullband_bits(&self) -> usize {
        16_usize
            .saturating_add(self.sections_and_lines.bit_len())
            .saturating_add(self.scale_factor_deltas.bit_len())
    }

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
        audio_substream(limit_bytes, |w| write_single_channel_element(w, spectrum))?,
        presentation_substream(Layout::Mono, limit_bytes)?,
    ];
    assemble(
        sequence_counter,
        Layout::Mono,
        &substreams,
        limit_bytes,
        TocRate::Unspecified,
    )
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
        audio_substream(limit_bytes, |w| write_five_x_channel_element(w, spectra))?,
        presentation_substream(Layout::FiveOne, limit_bytes)?,
    ];
    if let Some(bytes) = oversized_substream_payload(&substreams) {
        return Err(Error::FiveOnePayloadTooLarge {
            bytes,
            limit_bytes: SUBSTREAM_PAYLOAD_LIMIT_BYTES,
        });
    }
    assemble(
        sequence_counter,
        Layout::FiveOne,
        &substreams,
        limit_bytes,
        TocRate::Unspecified,
    )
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
        substreams.push(audio_substream(limit_bytes, |w| {
            write_single_channel_element(w, spectrum)
        })?);
    }
    substreams.push(write_oamd_substream(oamd, limit_bytes)?);
    substreams.push(presentation_substream(layout, limit_bytes)?);
    if let Some(bytes) = oversized_substream_payload(&substreams) {
        return Err(Error::SubstreamPayloadTooLarge {
            bytes,
            limit_bytes: SUBSTREAM_PAYLOAD_LIMIT_BYTES,
        });
    }
    assemble(
        sequence_counter,
        layout,
        &substreams,
        limit_bytes,
        TocRate::Unspecified,
    )
}

/// 写出一帧 A-JOC 的 `raw_ac4_frame`，总长不超过 `limit_bytes`。`downmix` 取 [`AjocDownmix::Static`] 时为
/// ADR-0008 的 M3，取 [`AjocDownmix::Dynamic`] 时为 ADR-0009、ADR-0020 的动态布局。
///
/// 静态核心只用五路，动态核心的列序见 [`AjocCoreLayout::positions`]。`dry` 按对象顺序给出各对象的细量化 dry 索引，列与 `core` 同序；
/// `oamd` 是这一帧上混对象的 OAMD，每块的对象顺序与 `dry` 相同。帧内依次是 `ac4_toc`、A-JOC 音频子流和
/// presentation 子流，不写 `fill_area`。OAMD 需要前值的帧写作依赖帧，A-JOC 参数只用频率差分，不另外产生依赖。
/// 动态核心的 OAMD 每帧都从采样 0 独立建立，所以依赖与否仍由 `oamd` 决定；依赖帧中两份 OAMD 的首块都显式写复用和
/// 差分标志（ADR-0009 第 2 条）。
///
/// 静态核心上混 1–15 个对象，动态核心上混 1–20 个，16 个起 TOC 写扩展位。`md_compat` 取表 55 的最低等级：
/// 按对象数和全带核心路数共同决定（[`AjocCoreLayout::minimum_md_compat`]）。
///
/// # Errors
///
/// - 非五路静态核心或未支持的动态布局：[`Error::UnsupportedAjocCoreChannels`]。
/// - 对象数超出核心的上限 [`AjocDownmix::max_objects`]：[`Error::UnsupportedObjectCount`]。
/// - `oamd` 每块的对象数与 `dry` 不同：[`Error::AjocObjectMismatch`]。
/// - 序号 0 的首帧需要前帧元数据：[`Error::FirstFrameNeedsPreroll`]。
/// - dry 索引超过 100：[`Error::AjocIndexOutOfRange`]。
/// - 两个子流合计超过 8192 字节：[`Error::SubstreamPayloadTooLarge`]。
/// - 帧或任一子结构超过 `limit_bytes`：[`Error::CapacityExceeded`]。
/// - `limit_bytes` 换算成位数时溢出：[`Error::CapacityTooLarge`]。
#[cfg(feature = "ajoc-tables")]
pub fn write_ajoc_frame<const N: usize>(
    sequence_counter: SequenceCounter,
    downmix: AjocDownmix,
    core: &[LongFrameSpectrum; N],
    dry: &[AjocDryRow<N>],
    oamd: &OamdFrame,
    limit_bytes: usize,
) -> Result<Vec<u8>> {
    let core = CoreAudio {
        spectra: core,
        aspx: None,
        lfe: None,
    };
    write_ajoc_frame_with(
        sequence_counter,
        downmix,
        core,
        AjocDryMatrix::dense(dry),
        oamd,
        limit_bytes,
        TocRate::Unspecified,
        FrameLinks::NONE,
        MdCompat::Minimum,
    )
}

/// 写出一帧 ADR-0009 M4-2 的 `raw_ac4_frame`：在 M4-1 的动态五点核心上改用 A-SPX，`aspx` 依次是核心 L、R、C、
/// 后左、后右的包络与噪声索引。其余参数和帧结构同 [`write_ajoc_frame`]。`core` 的谱应只含交叉子带以下的成分，
/// 即零基 MDCT 谱线 1888 以下（ADR-0009 第 3 条）。I 帧写 `aspx_config()` 和各元素的交叉子带偏移，
/// 依赖帧省略二者。写同步帧序列时，其最近的 I 帧须已写入 A-SPX 配置及交叉偏移。
/// [`crate::write_ajoc_mp4`] 在封装时核对该配置依赖。
///
/// # Errors
///
/// 同 [`write_ajoc_frame`]。
#[cfg(feature = "ajoc-tables")]
pub fn write_aspx_ajoc_frame<const N: usize>(
    sequence_counter: SequenceCounter,
    core: &[LongFrameSpectrum; N],
    aspx: &[AspxEnvelope; N],
    dry: &[AjocDryRow<N>],
    oamd: &OamdFrame,
    limit_bytes: usize,
) -> Result<Vec<u8>> {
    write_dynamic_ajoc_frame(
        sequence_counter,
        DynamicCore {
            spectra: core,
            aspx: Some(aspx),
            lfe: None,
        },
        AjocDryMatrix::dense(dry),
        oamd,
        limit_bytes,
    )
}

/// 动态核心一帧的音频，N 为全带列数（5、7、9、11）。
#[cfg(feature = "ajoc-tables")]
#[derive(Debug, Clone, Copy)]
pub struct DynamicCore<'a, const N: usize = AJOC_CORE_CHANNELS> {
    /// 全带谱列序见 [`AjocCoreLayout::positions`]。取 A-SPX 时只应含零基 MDCT 谱线 1888 以下的成分（ADR-0009 第 3 条）。
    pub spectra: &'a [LongFrameSpectrum; N],
    /// 取 ADR-0009 M4-2 的最小 A-SPX 时，各路的包络与噪声索引，顺序同 `spectra`。`None` 用 SIMPLE。
    pub aspx: Option<&'a [AspxEnvelope; N]>,
    /// ADR-0010 的独立 LFE 谱，`max_sfb` 不超过 [`LFE_MAX_SFB`]。`None` 时写 `b_lfe = 0`。
    pub lfe: Option<&'a LongFrameSpectrum>,
}

/// 写出一帧动态核心的 `raw_ac4_frame`。核心写法见 [`DynamicCore`]，其余参数和帧结构同 [`write_ajoc_frame`]。
///
/// 有 LFE 时 TOC 写 `b_lfe = 1`，`var_channel_element()` 在 A-SPX 配置与压扩之后、全带声道数据之前写 LFE 的
/// `mono_data(1)`。核心与上混两份 OAMD 都以 LFE 为对象 0：活动、增益 0 dB、逐块关闭 trim，没有渲染信息
/// （`TS103190-2:v1.3.1:6.2.3.4`、`TS103190-2:v1.3.1:6.2.4.4`，ADR-0010 第 2 条）。A-JOC 参数只含全带对象，
/// `dac4` 与无 LFE 时相同。
///
/// `dry` 的参数带数、稀疏矩阵、对象缺席、量化方式、第二个数据点、去相关器与 wet 子矩阵以及带数约简见
/// [`AjocDryMatrix`]（ADR-0012 第 2、3 条，ADR-0013 第 2 条，ADR-0014 第 2 条，ADR-0015 第 2 条，ADR-0016 第 2 条）。
/// 第一个数据点从时隙 0 起生效。这些写法都不跨帧，帧是否独立仍只由 OAMD 决定。
///
/// # Errors
///
/// - LFE 谱的 `max_sfb` 超过 [`LFE_MAX_SFB`]：[`Error::LfeBandsOutOfRange`]。
/// - 缺席标志的个数与对象数不同：[`Error::AjocAbsentFlagsMismatch`]。
/// - 第二个数据点的对象数不同：[`Error::AjocSecondPointMismatch`]。
/// - 第二个数据点的起始时隙不在 1–31：[`Error::AjocDataPointStartOutOfRange`]。
/// - 任一数据点所写参数带之外的 dry 索引不是 50：[`Error::AjocUnusedBandNotZero`]。
/// - 粗量化时任一数据点所写参数带内有奇数索引：[`Error::AjocIndexNotCoarse`]。
/// - 去相关器个数不在 1–7：[`Error::UnsupportedDecorrelatorCount`]。
/// - wet 与 dry 的数据点个数不同：[`Error::AjocWetPointMismatch`]；任一数据点 wet 行的对象数不同：
///   [`Error::AjocWetRowsMismatch`]。
/// - 任一数据点在所写去相关器或参数带之外的 wet 索引不是 20：[`Error::AjocUnusedWetNotZero`]。
/// - 粗量化时任一数据点所写的 wet 索引有奇数：[`Error::AjocWetIndexNotCoarse`]。
/// - 缺席对象在任一数据点的 dry 索引不全为 50 或 wet 索引不全为 20：[`Error::AjocAbsentObjectNotSilent`]。
/// - 带数约简与去相关器同用：[`Error::AjocBandReductionWithDecorrelators`]。
/// - 其余同 [`write_ajoc_frame`]。
#[cfg(feature = "ajoc-tables")]
pub fn write_dynamic_ajoc_frame<const N: usize>(
    sequence_counter: SequenceCounter,
    core: DynamicCore<'_, N>,
    dry: AjocDryMatrix<'_, N>,
    oamd: &OamdFrame,
    limit_bytes: usize,
) -> Result<Vec<u8>> {
    write_linked_dynamic_ajoc_frame(
        sequence_counter,
        core,
        dry,
        oamd,
        limit_bytes,
        FrameLinks::NONE,
        MdCompat::Minimum,
    )
}

/// 同 [`write_dynamic_ajoc_frame`]，入口请求、依赖帧的 dry 与 wet 时间差分和两份 OAMD 的写法按 `links`
/// （ADR-0012 第 4、5 条，ADR-0015 第 3 条），presentation 的兼容等级按 `md_compat`（ADR-0018 第 3 条）。
///
/// # Errors
///
/// - 写作 I 帧时任一份 OAMD 省去全部块：[`Error::OamdFieldOutOfRange`]，字段为 `num_obj_info_blocks`。
/// - dry 或 wet 时间差分前值的对象数与 dry 参数不同：[`Error::AjocTimeReferenceMismatch`]。
/// - 复用参照的对象数与 OAMD 不同：[`Error::OamdObjectCountMismatch`]。
/// - 指定的兼容等级不可用：[`Error::UnsupportedMdCompat`]。
/// - 其余同 [`write_dynamic_ajoc_frame`]。
#[cfg(feature = "ajoc-tables")]
pub(crate) fn write_linked_dynamic_ajoc_frame<const N: usize>(
    sequence_counter: SequenceCounter,
    core: DynamicCore<'_, N>,
    dry: AjocDryMatrix<'_, N>,
    oamd: &OamdFrame,
    limit_bytes: usize,
    links: FrameLinks<'_, N>,
    md_compat: MdCompat,
) -> Result<Vec<u8>> {
    write_ajoc_frame_with(
        sequence_counter,
        AjocDownmix::Dynamic,
        core.audio(),
        dry,
        oamd,
        limit_bytes,
        TocRate::Unspecified,
        links,
        md_compat,
    )
}

/// 写出一帧恒定码率的动态五点核心 `raw_ac4_frame`（ADR-0011 第 2、4 条）。
///
/// TOC 写 `b_wait_frames = 1`、`wait_frames = 0`，不写 `br_code`。最后一个子流之后写全零 `fill_area`，
/// 使帧长恰为 `frame_bytes`（`TS103190-1:v1.4.1:4.3.1.1`）。其余内容同 [`write_dynamic_ajoc_frame`]。
///
/// # Errors
///
/// - 未填充的帧长超过 `frame_bytes`：[`Error::ConstantRateFrameTooLarge`]。
/// - 无法为 `frame_bytes` 字节的结果预留内存：[`Error::OutputAllocationFailed`]。
/// - 其余同 [`write_dynamic_ajoc_frame`]，帧长上限足以容纳 8192 字节的子流。
#[cfg(feature = "ajoc-tables")]
pub fn write_constant_rate_ajoc_frame<const N: usize>(
    sequence_counter: SequenceCounter,
    core: DynamicCore<'_, N>,
    dry: AjocDryMatrix<'_, N>,
    oamd: &OamdFrame,
    frame_bytes: usize,
) -> Result<Vec<u8>> {
    pad_constant_rate_frame(
        write_unpadded_constant_rate_frame(
            sequence_counter,
            core,
            dry,
            oamd,
            FrameLinks::NONE,
            MdCompat::Minimum,
        )?,
        frame_bytes,
    )
}

/// 写恒定码率帧的未填充部分，供逐候选计量（ADR-0011 第 2 条）。跨帧写法和兼容等级同
/// [`write_linked_dynamic_ajoc_frame`]。
#[cfg(feature = "ajoc-tables")]
pub(crate) fn write_unpadded_constant_rate_frame<const N: usize>(
    sequence_counter: SequenceCounter,
    core: DynamicCore<'_, N>,
    dry: AjocDryMatrix<'_, N>,
    oamd: &OamdFrame,
    links: FrameLinks<'_, N>,
    md_compat: MdCompat,
) -> Result<Vec<u8>> {
    write_ajoc_frame_with(
        sequence_counter,
        AjocDownmix::Dynamic,
        core.audio(),
        dry,
        oamd,
        UNPADDED_FRAME_LIMIT_BYTES,
        TocRate::Constant,
        links,
        md_compat,
    )
}

/// 在最后一个子流之后补零，使帧长恰为 `frame_bytes`。
#[cfg(feature = "ajoc-tables")]
pub(crate) fn pad_constant_rate_frame(mut frame: Vec<u8>, frame_bytes: usize) -> Result<Vec<u8>> {
    let fill_bytes =
        frame_bytes
            .checked_sub(frame.len())
            .ok_or(Error::ConstantRateFrameTooLarge {
                bytes: frame.len(),
                frame_bytes,
            })?;
    frame
        .try_reserve_exact(fill_bytes)
        .map_err(|_| Error::OutputAllocationFailed { bytes: frame_bytes })?;
    frame.resize(frame_bytes, 0);
    Ok(frame)
}

#[cfg(feature = "ajoc-tables")]
impl<'a, const N: usize> DynamicCore<'a, N> {
    fn audio(self) -> CoreAudio<'a, N> {
        CoreAudio {
            spectra: self.spectra,
            aspx: self.aspx.map(|envelopes| AspxCore {
                envelopes,
                settings: if N == AJOC_CORE_CHANNELS {
                    &M4_2_ASPX_SETTINGS
                } else {
                    &crate::aspx::WIDE_ASPX_SETTINGS
                },
            }),
            lfe: self.lfe,
        }
    }
}

/// 一帧核心的音频。`aspx` 和 `lfe` 只用于动态核心。
#[cfg(feature = "ajoc-tables")]
#[derive(Debug, Clone, Copy)]
struct CoreAudio<'a, const N: usize = AJOC_CORE_CHANNELS> {
    spectra: &'a [LongFrameSpectrum; N],
    aspx: Option<AspxCore<'a, N>>,
    lfe: Option<&'a LongFrameSpectrum>,
}

/// [`write_ajoc_frame`]、[`write_aspx_ajoc_frame`] 与 [`write_dynamic_ajoc_frame`] 的共同实现。`links` 给出入口请求、
/// 依赖帧的 dry 时间差分和两份 OAMD 的写法（ADR-0012 第 4、5 条），`md_compat` 给出 presentation 的兼容等级
/// （ADR-0018 第 3 条）。
#[cfg(feature = "ajoc-tables")]
#[expect(
    clippy::too_many_arguments,
    reason = "各参数分别对应帧序号、核心、上混参数、OAMD、长度上限、码率信令、跨帧写法和兼容等级"
)]
fn write_ajoc_frame_with<const N: usize>(
    sequence_counter: SequenceCounter,
    downmix: AjocDownmix,
    core: CoreAudio<'_, N>,
    dry: AjocDryMatrix<'_, N>,
    oamd: &OamdFrame,
    limit_bytes: usize,
    rate: TocRate,
    links: FrameLinks<'_, N>,
    md_compat: MdCompat,
) -> Result<Vec<u8>> {
    let lfe = core.lfe.filter(|_| downmix == AjocDownmix::Dynamic);
    if let Some(spectrum) = lfe
        && spectrum.max_sfb > LFE_MAX_SFB
    {
        return Err(Error::LfeBandsOutOfRange {
            max_sfb: spectrum.max_sfb,
        });
    }
    let objects = dry.rows.len();
    if objects == 0 || objects > downmix.max_objects() {
        return Err(Error::UnsupportedObjectCount {
            objects,
            max: downmix.max_objects(),
        });
    }
    if oamd.objects() != objects {
        return Err(Error::AjocObjectMismatch {
            parameter_rows: objects,
            oamd_objects: oamd.objects(),
        });
    }
    let core_layout = AjocCoreLayout::new(N)?;
    if downmix == AjocDownmix::Static && core_layout != AjocCoreLayout::Five {
        return Err(Error::UnsupportedAjocCoreChannels { channels: N });
    }
    let md_compat = md_compat.resolve(downmix, core_layout, objects)?;
    let core_oamd = match downmix {
        AjocDownmix::Static => None,
        AjocDownmix::Dynamic => Some(dynamic_core_oamd(core_layout)?),
    };
    // 两侧都能从帧首独立建立状态时才可能是 I 帧（ADR-0009 第 2 条）；还须请求了入口（ADR-0012 第 4 条）。
    let independent = writes_iframe(links.entry, oamd)
        && core_oamd.as_ref().is_none_or(OamdFrame::is_independent);
    if sequence_counter == SequenceCounter::FIRST && !independent {
        return Err(Error::FirstFrameNeedsPreroll);
    }
    let omitted = links.upmix_oamd == OamdCoding::Omitted
        || (core_oamd.is_some() && links.core_oamd == OamdCoding::Omitted);
    if independent && omitted {
        // I 帧的每份 OAMD 至少要有一块（TS103190-2:v1.3.1:6.3.9.3.6）。
        return Err(Error::OamdFieldOutOfRange {
            field: "num_obj_info_blocks",
            value: 0,
        });
    }
    let links = if independent {
        FrameLinks {
            previous: None,
            ..links
        }
    } else {
        links
    };
    let layout = Layout::Ajoc {
        downmix,
        core_layout,
        objects,
        independent,
        lfe: lfe.is_some(),
        md_compat,
    };
    let content = AjocContent {
        core: core.spectra,
        core_oamd: core_oamd.as_ref(),
        dry,
        oamd,
        iframe: independent,
        aspx: core.aspx.filter(|_| downmix == AjocDownmix::Dynamic),
        lfe,
        links,
    };
    let substreams = [
        audio_substream(limit_bytes, |w| {
            write_audio_data_ajoc(w, content, 0, ObjectTrim::Disabled)
        })?,
        presentation_substream(layout, limit_bytes)?,
    ];
    if let Some(bytes) = oversized_substream_payload(&substreams) {
        return Err(Error::SubstreamPayloadTooLarge {
            bytes,
            limit_bytes: SUBSTREAM_PAYLOAD_LIMIT_BYTES,
        });
    }
    assemble(sequence_counter, layout, &substreams, limit_bytes, rate)
}

/// 动态核心每帧的 OAMD：采样 0 的一个零时长斜坡块，按 [`AjocCoreLayout::positions`] 排列，增益 0 dB。
#[cfg(feature = "ajoc-tables")]
pub(crate) fn dynamic_core_oamd(layout: AjocCoreLayout) -> Result<OamdFrame> {
    let mut objects = Vec::with_capacity(layout.channels());
    for &(x, y, z) in layout.positions() {
        objects.push(ObjectProperties {
            gain: ObjectGain::UNITY,
            position: ObjectPosition::new(x, y, z)?,
        });
    }
    OamdFrame::new(0, vec![OamdBlock::new(0, 0, objects)?])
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
    rate: TocRate,
) -> Result<Vec<u8>> {
    let sizes: Vec<usize> = substreams.iter().map(Vec::len).collect();
    let mut frame = BitWriter::new(limit_bytes)?;
    write_toc(&mut frame, sequence_counter, layout, &sizes, rate)?;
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
    rate: TocRate,
) -> Result<()> {
    w.write_bits(BITSTREAM_VERSION, 2)?;
    w.write_bits(u64::from(sequence_counter.value()), 10)?;
    match rate {
        TocRate::Unspecified => w.write_bool(false)?, // b_wait_frames
        TocRate::Constant => {
            w.write_bool(true)?; // b_wait_frames
            w.write_bits(0, 3)?; // wait_frames = 0：CBR，其后没有 br_code
        }
    }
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

/// 本子集 TOC 的开头字段（`TS103190-2:v1.3.1:6.2.1.1`）。
struct TocHeader {
    sequence_counter: usize,
    rate: TocRate,
    /// `b_iframe_global`。
    independent: bool,
}

/// 读取 TOC 开头：版本 2、10 位序号、码率信令、`fs_index`、4 位帧率索引和 `b_iframe_global`。`wait_frames` 只接受 0
/// （ADR-0011 第 4 条），ABR 与 VBR 的声明不在本子集内。
fn read_toc_header(bits: &mut TocReader<'_>) -> Option<TocHeader> {
    let version = bits.read(2)?;
    let sequence_counter = bits.read(10)?;
    let rate = match bits.read(1)? {
        0 => TocRate::Unspecified,
        _ if bits.read(3)? == 0 => TocRate::Constant,
        _ => return None,
    };
    let fixed = u64::try_from(version).ok()? == BITSTREAM_VERSION
        && u64::try_from(bits.read(1)?).ok()? == FS_INDEX
        && u64::try_from(bits.read(4)?).ok()? == FRAME_RATE_INDEX;
    let independent = bits.read(1)? != 0;
    fixed.then_some(TocHeader {
        sequence_counter,
        rate,
        independent,
    })
}

/// 码率声明符合轨道时，返回 TOC 的 `b_iframe_global`（`TS103190-2:v1.3.1:6.2.1.1`）。
pub(crate) fn toc_sync_flag(raw: &[u8], expected_rate: TocRate) -> Option<bool> {
    let header = read_toc_header(&mut TocReader::new(raw))?;
    (header.rate == expected_rate).then_some(header.independent)
}

/// A-JOC 组轨所需的 TOC 字段和动态核心的编码模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct AjocSampleInfo {
    /// `b_static_dmx` 对应的核心写法。
    pub(crate) downmix: AjocDownmix,
    pub(crate) core_layout: AjocCoreLayout,
    /// 上混对象数 `n_fullband_upmix_signals`。
    pub(crate) objects: usize,
    /// `b_iframe_global`。
    pub(crate) independent: bool,
    /// 动态核心的 `var_codec_mode = ASPX`。静态核心沿用 M3 的 SIMPLE 模式。
    pub(crate) aspx: bool,
    /// `b_lfe`：ADR-0010 动态核心的独立 LFE。
    pub(crate) lfe: bool,
    /// TOC 写 `wait_frames = 0`：ADR-0011 的恒定码率帧。
    pub(crate) constant_rate: bool,
    /// presentation 的 `md_compat`（ADR-0018 第 3 条）。
    pub(crate) md_compat: u8,
}

/// 读回 ADR-0008、ADR-0009 固定配置的 TOC。先取可变字段，再用同一写帧语法核对完整 TOC 和载荷边界，
/// 动态核心的路数和对象分配也由这一对照核对。不依赖谱或 Huffman 码表，因而也可单独复用已有的帧。
pub(crate) fn ajoc_sample_info(raw: &[u8]) -> Option<AjocSampleInfo> {
    ajoc_sample_layout(raw).map(|(info, _)| info)
}

/// 同 [`ajoc_sample_info`]，另给出两个子流在 `raw` 中的字节范围。其后只能是恒定码率帧的全零 `fill_area`。
pub(crate) fn ajoc_sample_layout(raw: &[u8]) -> Option<(AjocSampleInfo, core::ops::Range<usize>)> {
    // 序号占位 2..12，md_compat 占位 25..28，b_lfe 在位 63，b_static_dmx 在位 64（TS103190-2:v1.3.1:6.2.1.9）。
    // 恒定码率的 TOC 在 b_wait_frames 之后另有 3 位 wait_frames，以下各位后移 3 位。静态核心的
    // n_fullband_upmix_signals_minus1 占位 69..73，substream_index_table 从位 80 开始；动态核心在 b_static_dmx 后
    // 多出 4 位核心路数和 1 位 b_dyn_objects_only，两者各后移 5 位。16 个起的上混对象另有 4 位扩展，
    // substream_index_table 再后移 4 位。其他布局的位偏移不同，由下方的完整 TOC 对照排除。
    let mut bits = TocReader::new(raw);
    let header = read_toc_header(&mut bits)?;
    let counter = SequenceCounter::new(u16::try_from(header.sequence_counter).ok()?).ok()?;
    bits.skip(6)?; // b_single_presentation 至 presentation_version()
    let md_compat = u8::try_from(bits.read(3)?).ok()?;
    bits.skip(35)?; // b_presentation_id 至 b_lfe 之前
    let lfe = bits.read(1)? == 1;
    let (downmix, core_layout) = if bits.read(1)? == 1 {
        (AjocDownmix::Static, AjocCoreLayout::Five)
    } else {
        let channels = bits.read(4)?.checked_add(1)?;
        bits.skip(1)?; // b_dyn_objects_only，由下面的 TOC 重写核对
        (AjocDownmix::Dynamic, AjocCoreLayout::new(channels).ok()?)
    };
    if lfe && downmix == AjocDownmix::Static {
        return None; // 静态 5.1 核心不在本子集内（ADR-0010 第 1 条）。
    }
    bits.skip(4)?; // b_oamd_common_data_present 与 oamd_common_data()
    let mut objects = bits.read(4)?.checked_add(1)?;
    if objects == 16 {
        // variable_bits(3)（TS103190-2:v1.3.1:6.2.1.9）。静态核心不能有 16 个对象；动态核心的累计值超出上限即停止读取。
        let limit = downmix.max_objects().checked_sub(objects)?;
        objects = objects.checked_add(bits.read_variable_bits(3, limit)?)?;
    }
    bits.skip(7)?; // 上混的 bed_dyn_obj_assignment() 至 b_content_type
    let independent = header.independent;
    if bits.read(2)? != 2 {
        return None;
    }
    let mut sizes = [0; 2];
    for size in &mut sizes {
        let extended = bits.read(1)? != 0;
        let low = bits.read(10)?;
        let mut high = 0_usize;
        if extended {
            // variable_bits(2)，每个续组前将 (值 + 1) 乘以 4。
            loop {
                high = high.checked_add(bits.read(2)?)?;
                if high > SUBSTREAM_PAYLOAD_LIMIT_BYTES >> 10 {
                    return None;
                }
                if bits.read(1)? == 0 {
                    break;
                }
                high = high.checked_add(1)?.checked_mul(4)?;
            }
        }
        *size = low.checked_add(high << 10)?;
    }
    let [audio_bytes, presentation_bytes] = sizes;
    let payload_bytes = audio_bytes.checked_add(presentation_bytes)?;
    if payload_bytes > SUBSTREAM_PAYLOAD_LIMIT_BYTES {
        return None;
    }
    let layout = Layout::Ajoc {
        downmix,
        core_layout,
        objects,
        independent,
        lfe,
        md_compat,
    };
    // 用同一写帧语法重写 TOC：其后紧接两个子流，恒定码率帧的帧尾只能是全零填充。md_compat 在重写时按
    // ADR-0018 第 3 条核对。
    let mut toc = BitWriter::new(raw.len()).ok()?;
    write_toc(&mut toc, counter, layout, &sizes, header.rate).ok()?;
    let toc = toc.finish().ok()?;
    let (payload, fill) = raw
        .strip_prefix(toc.as_slice())?
        .split_at_checked(payload_bytes)?;
    let padded = match header.rate {
        TocRate::Unspecified => fill.is_empty(),
        TocRate::Constant => fill.iter().all(|&byte| byte == 0),
    };
    if !padded {
        return None;
    }
    let (audio, presentation) = payload.split_at_checked(audio_bytes)?;
    let data = ajoc_audio_payload(layout, audio, presentation)?;
    let aspx =
        downmix == AjocDownmix::Dynamic && dynamic_core_uses_aspx(data, independent, core_layout)?;
    let info = AjocSampleInfo {
        downmix,
        core_layout,
        objects,
        independent,
        aspx,
        lfe,
        constant_rate: header.rate == TocRate::Constant,
        md_compat,
    };
    Some((info, toc.len()..toc.len().checked_add(payload_bytes)?))
}

/// 动态核心的 `audio_data_ajoc()` 从活动标志和可选的全带活动掩码开始，其后是
/// `var_codec_mode`。A-SPX 的 I 帧接 15 位 `aspx_config()`（`TS103190-2:v1.3.1:6.2.3.4`、
/// `TS103190-2:v1.3.1:6.2.4.4`、`TS103190-1:v1.4.1:4.2.12.1`）。
fn dynamic_core_uses_aspx(data: &[u8], independent: bool, layout: AjocCoreLayout) -> Option<bool> {
    let mut bits = TocReader::new(data);
    if bits.read(1)? != 0 {
        bits.skip(layout.channels())?;
    }
    let aspx = bits.read(1)? != 0;
    if aspx && independent {
        bits.read(15)?;
    }
    Some(aspx)
}

/// 按两个 TOC 切片各自的边界核对 `audio_size`、音频末尾的 `metadata()` 和本子集的 presentation 字段
/// （`TS103190-2:v1.3.1:6.2.2.2`、`TS103190-2:v1.3.1:6.2.2.3`；ADR-0008、ADR-0009）。
fn ajoc_audio_payload<'a>(
    layout: Layout,
    audio: &'a [u8],
    presentation: &[u8],
) -> Option<&'a [u8]> {
    let (header, body) = audio.split_first_chunk::<2>()?;
    let size_field = u16::from_be_bytes(*header);
    let audio_size = usize::from(size_field >> 1);
    // b_more_bits 后的 variable_bits(7) 以整字节编码。在 8192 字节上限内，高位只能取零。
    let body = if size_field & 1 != 0 {
        body.strip_prefix(&[0])?
    } else {
        body
    };
    if audio_size == 0 {
        return None;
    }
    let (data, metadata) = body.split_at_checked(audio_size)?;
    let mut expected = BitWriter::new(metadata.len()).ok()?;
    write_metadata(&mut expected).ok()?;
    expected.byte_align();
    if expected.finish().ok()? != metadata {
        return None;
    }
    (presentation_substream(layout, presentation.len()).ok()? == presentation).then_some(data)
}

/// 高位在前读取本子集的 TOC 与音频头字段。越界时返回 `None`。
struct TocReader<'a> {
    data: &'a [u8],
    position: usize,
}

impl<'a> TocReader<'a> {
    const fn new(data: &'a [u8]) -> Self {
        Self { data, position: 0 }
    }

    /// 跳过 `width` 位，不检查是否越界；越界由其后的读取报告。
    fn skip(&mut self, width: usize) -> Option<()> {
        self.position = self.position.checked_add(width)?;
        Some(())
    }

    /// 读取 `variable_bits(n_bits)`（`TS103190-1:v1.4.1:4.2.2`）。累计值超过 `limit` 时返回 `None`，不再读后续分组。
    fn read_variable_bits(&mut self, n_bits: usize, limit: usize) -> Option<usize> {
        let step = 1_usize.checked_shl(u32::try_from(n_bits).ok()?)?;
        let mut value = 0_usize;
        loop {
            value = value.checked_add(self.read(n_bits)?)?;
            if value > limit {
                return None;
            }
            if self.read(1)? == 0 {
                return Some(value);
            }
            value = value.checked_mul(step)?.checked_add(step)?;
        }
    }

    /// 读取 `width` 位无符号数，`width` 不超过 32。
    fn read(&mut self, width: usize) -> Option<usize> {
        if width > 32 {
            return None;
        }
        let mut value = 0_usize;
        for _ in 0..width {
            let byte = self.data.get(self.position / 8)?;
            let shift = 7_usize.checked_sub(self.position % 8)?;
            let bit = byte.checked_shr(u32::try_from(shift).ok()?)? & 1;
            value = value.checked_mul(2)?.checked_add(usize::from(bit))?;
            self.position = self.position.checked_add(1)?;
        }
        Some(value)
    }
}

/// `ac4_presentation_v1_info`（`TS103190-2:v1.3.1:6.2.1.3`），含 `ac4_presentation_substream_info`。
fn write_presentation_v1_info(w: &mut BitWriter, layout: Layout) -> Result<()> {
    w.write_bool(true)?; // b_single_substream_group
    // presentation_version() = 1：b_tmp 依次为 1、0（`TS103190-1:v1.4.1:4.2.3.3`）。
    w.write_bool(true)?;
    w.write_bool(false)?;
    // md_compat（`TS103190-2:v1.3.1:6.3.2.2.3` 表 55）：M1 取 0；含对象的 presentation 不能取 0，M2 取 1。
    // 5.1 有 5 个 track（不计 mono_data 中置 b_lfe 的 LFE），超过 md_compat = 0 的 2 个，取 1。
    // A-JOC 的等级取决于全带核心路数、上混对象数和指定的等级（ADR-0008 第 2 条、ADR-0018 第 3 条）。
    let md_compat = match layout {
        Layout::Mono => 0,
        Layout::Objects { .. } | Layout::FiveOne => 1,
        Layout::Ajoc {
            downmix,
            core_layout,
            objects,
            md_compat,
            ..
        } => {
            check_md_compat(downmix, core_layout, objects, md_compat)?;
            u64::from(md_compat)
        }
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
            downmix,
            core_layout,
            objects,
            independent,
            lfe,
            ..
        } => {
            w.write_bool(true)?; // b_single_substream
            w.write_bool(false)?; // b_channel_coded
            w.write_bool(false)?; // b_oamd_substream：OAMD 放在 A-JOC 一侧（表 7）
            w.write_bool(true)?; // b_ajoc
            // ac4_substream_info_ajoc()：LFE 属于动态对象集合，不进 bed_dyn_obj_assignment()（6.3.2.8.2）。
            w.write_bool(lfe)?; // b_lfe
            match downmix {
                AjocDownmix::Static => w.write_bool(true)?, // b_static_dmx：n_fullband_dmx_signals = 5
                AjocDownmix::Dynamic => {
                    w.write_bool(false)?; // b_static_dmx
                    w.write_bits(core_layout.count_code(), 4)?; // n_fullband_dmx_signals_minus1
                    w.write_bool(true)?; // bed_dyn_obj_assignment()：b_dyn_objects_only（6.2.1.10）
                }
            }
            w.write_bool(true)?; // b_oamd_common_data_present
            write_oamd_common_data(w)?;
            write_upmix_signal_count(w, objects)?;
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

/// `n_fullband_upmix_signals_minus1` 占 4 位，加 1 后为 16 时再写 `variable_bits(3)`（`TS103190-2:v1.3.1:6.2.1.9`）。
/// 16–23 个对象只用一组扩展，即 3 位的对象数减 16 和 1 位结束标志（ADR-0018 第 2 条）。
fn write_upmix_signal_count(w: &mut BitWriter, objects: usize) -> Result<()> {
    let objects = u64::try_from(objects).unwrap_or(u64::MAX);
    match objects.checked_sub(16) {
        // 调用方已排除 0 个对象；万一为 0，按 u64::MAX 写 4 位会报位宽错误。
        None => w.write_bits(objects.checked_sub(1).unwrap_or(u64::MAX), 4),
        Some(extension) => {
            w.write_bits(15, 4)?;
            w.write_variable_bits(extension, 3)
        }
    }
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
fn audio_substream(
    limit_bytes: usize,
    encode: impl FnOnce(&mut BitWriter) -> Result<()>,
) -> Result<Vec<u8>> {
    // audio_size 计入 audio_data 及其后的 fill_bits 和对齐位（`TS103190-1:v1.4.1:4.3.4.1`）。
    // audio_size 字段占 16 + 8k 位，audio_data 因此从字节边界开始，单独对齐后的字节数就是 audio_size。
    let mut audio = BitWriter::new(limit_bytes)?;
    encode(&mut audio)?;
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

/// `ajoc(n_dmx, n_umx)`（`TS103190-2:v1.3.1:6.2.5.1`–`TS103190-2:v1.3.1:6.2.5.5`）：第一个数据点从 `start_slot` 起一步
/// 切换，`dry` 给出第二个数据点时它从自己的起始时隙起一步切换（ADR-0014 第 2 条）。参数带数、稀疏矩阵、对象缺席和
/// 量化方式按 `dry` 的写法（ADR-0012 第 2、3 条，ADR-0013 第 2 条）。给出 wet 子矩阵时写 `ajoc_num_decorr` 个去相关器，
/// 都写 `ajoc_decorr_enable = 1`，否则写 `ajoc_num_decorr = 0`（ADR-0015 第 2 条）。
/// 没有 `previous` 时写 `ajoc_b_nodt = 1`，第一个数据点只用频率差分（`b_dfonly`）。依赖帧给出前值时写
/// `ajoc_b_nodt = 0`，各行写 `diff_type`，上一帧存在的对象逐行取频率差分与时间差分中较短者（ADR-0012 第 4 条）。
/// 第二个数据点的差分方式见 [`AjocDryMatrix`] 的说明。
/// 缺席对象不写配置和参数；稀疏矩阵的对象逐路写 `ajoc_mix_mtx_dry_present`、逐个去相关器写
/// `ajoc_mix_mtx_wet_present`，只传掩码为真的行。
#[cfg(feature = "ajoc-tables")]
fn write_ajoc<const N: usize>(
    w: &mut BitWriter,
    dry: AjocDryMatrix<'_, N>,
    start_slot: u8,
    previous: Option<AjocPrevious<'_, N>>,
) -> Result<()> {
    if let Some(second) = dry.second
        && !(start_slot < second.start && second.start <= AJOC_MAX_START_SLOT)
    {
        return Err(Error::AjocDataPointStartOutOfRange {
            first: start_slot,
            second: second.start,
        });
    }
    let coding = dry.plan(previous)?;
    let decorrelators = dry.decorrelators();
    w.write_bits(u64::try_from(decorrelators).expect("至多 7"), 3)?; // ajoc_num_decorr
    // ajoc_ctrl_info(n_dmx, ajoc_num_decorr, n_umx)（6.2.5.2）。
    for _ in 0..decorrelators {
        w.write_bool(true)?; // ajoc_decorr_enable
    }
    for object in &coding {
        w.write_bool(*object != ObjectCoding::Absent)?; // ajoc_object_present
    }
    // ajoc_data_point_info()（6.2.5.4）：一或两个数据点，各从起始时隙起一步切换。
    let starts = [Some(start_slot), dry.second.map(|second| second.start)];
    w.write_bits(if dry.second.is_some() { 2 } else { 1 }, 2)?; // ajoc_num_dpoints
    for start in starts.into_iter().flatten() {
        w.write_bits(u64::from(start), 5)?; // ajoc_start_pos
        w.write_bits(0, 6)?; // ajoc_ramp_len_minus1
    }
    for object in &coding {
        let ObjectCoding::Present { bands, mask } = object else {
            continue;
        };
        w.write_bits(u64::from(bands.code()), 3)?; // ajoc_num_bands_code
        w.write_bool(dry.quantization.quant_select())?; // ajoc_quant_select
        w.write_bool(mask.is_some())?; // ajoc_sparse_select
        if let Some(mask) = mask {
            for &present in &mask.dry {
                w.write_bool(present)?; // ajoc_mix_mtx_dry_present
            }
            for &present in mask.wet.iter().take(decorrelators) {
                w.write_bool(present)?; // ajoc_mix_mtx_wet_present：各去相关器都已启用
            }
        }
    }
    // ajoc_data(n_dmx, n_umx)（6.2.5.3）。
    w.write_bool(previous.is_none())?; // ajoc_b_nodt
    dry.for_each_row(&coding, previous, |matrix, values, coding| {
        write_ajoc_huff_data(w, matrix, dry.quantization, values, coding).map(|_| ())
    })
}

/// `audio_data_ajoc(n_umx, b_static_dmx, n_dmx, b_lfe, b_iframe)`（`TS103190-2:v1.3.1:6.2.3.4`），取值见 ADR-0008 第 3 条、
/// ADR-0009 第 2 条和 ADR-0010 第 2 条。有 LFE 时 `is_lfe[0] = 1`，两份 OAMD 都先写 LFE 对象。
/// 公开写帧器的数据点固定从时隙 0 生效，LFE 关闭 trim。历史时序探针按其记录取值。
#[cfg(feature = "ajoc-tables")]
fn write_audio_data_ajoc<const N: usize>(
    w: &mut BitWriter,
    content: AjocContent<'_, N>,
    start_slot: u8,
    lfe_trim: ObjectTrim,
) -> Result<()> {
    if let Some(core_oamd) = content.core_oamd {
        w.write_bool(false)?; // b_some_signals_inactive：活动掩码只覆盖全带信号
        write_dynamic_core(w, content.core, content.iframe, content.aspx, content.lfe)?;
        let coding = content.links.core_oamd;
        w.write_bool(true)?; // b_dmx_timing
        write_coded_timing_data(w, core_oamd, coding)?;
        // oamd_dyndata_single(5 + b_lfe, …, b_iframe, b_alternative = 0, …)：LFE 之后是全部动态对象。
        if content.lfe.is_some() {
            write_lfe_dyndata(w, core_oamd, content.iframe, lfe_trim, coding)?;
        }
        write_coded_object_major_dyndata(
            w,
            core_oamd,
            content.iframe,
            ObjectTrim::Disabled,
            coding,
        )?;
        w.write_bool(false)?; // b_oamd_extension_present
    } else {
        // audio_data_chan(5.0)：b_has_lfe = 0 的 5_X_channel_element。SIMPLE 没有 aspx_config()，与 b_iframe 无关。
        w.write_bits(0, 3)?; // 5_X_codec_mode = SIMPLE
        let [left, right, centre, ls, rs] = content.core.as_slice() else {
            return Err(Error::UnsupportedAjocCoreChannels { channels: N });
        };
        write_five_fullband_channels(w, [left, right, centre, ls, rs])?;
    }
    write_ajoc(w, content.dry, start_slot, content.links.previous)?;
    // ajoc_dmx_de_data(n_dmx, n_umx)（6.2.3.5）：没有对话对象，不写对话下混系数。
    w.write_bool(true)?; // b_dmx_de_cfg
    w.write_bool(false)?; // b_keep_dmx_de_coeffs
    w.write_bits(0, 2)?; // de_max_gain
    for _ in content.dry.rows {
        w.write_bool(false)?; // de_main_dlg_flag
    }
    let coding = content.links.upmix_oamd;
    w.write_bool(true)?; // b_umx_timing
    write_coded_timing_data(w, content.oamd, coding)?;
    // oamd_dyndata_single(N + b_lfe, …, b_iframe, b_alternative = 0, …)（6.2.8.3）：LFE 在对象 0，伪代码 15 把它插回
    // 上混输出的第 0 位（TS103190-2:v1.3.1:5.7.2.3）。
    if content.lfe.is_some() {
        write_lfe_dyndata(w, content.oamd, content.iframe, lfe_trim, coding)?;
    }
    write_coded_object_major_dyndata(
        w,
        content.oamd,
        content.iframe,
        ObjectTrim::Disabled,
        coding,
    )
}

/// 还原伪代码 14a 之前的元素次序（`TS103190-2:v1.3.1:5.7.2.1`）。
/// 奇数全带路数且 var_coding_config=0，最后三列对应 Qin_AJOC 的 L、R、C。
#[cfg(feature = "ajoc-tables")]
struct CoreElements<'a, T> {
    pairs: &'a [[T; 2]],
    front: &'a [T; 2],
    centre: &'a T,
}

#[cfg(feature = "ajoc-tables")]
impl<'a, T> CoreElements<'a, T> {
    fn new(columns: &'a [T]) -> Result<Self> {
        let channels = columns.len();
        AjocCoreLayout::new(channels)?;
        let (front, tail) = columns
            .split_first_chunk::<2>()
            .ok_or(Error::UnsupportedAjocCoreChannels { channels })?;
        let (centre, tail) = tail
            .split_first()
            .ok_or(Error::UnsupportedAjocCoreChannels { channels })?;
        let (pairs, _) = tail.as_chunks::<2>(); // 支持的列数均为奇数。
        Ok(Self {
            pairs,
            front,
            centre,
        })
    }
}

/// `TS103190-2:v1.3.1:6.2.4.4`。LFE 在全带数据之前写，A-SPX 按全带元素次序写。
#[cfg(feature = "ajoc-tables")]
fn write_dynamic_core<const N: usize>(
    w: &mut BitWriter,
    core: &[LongFrameSpectrum; N],
    iframe: bool,
    aspx: Option<AspxCore<'_, N>>,
    lfe: Option<&LongFrameSpectrum>,
) -> Result<()> {
    let spectra = CoreElements::new(core)?;
    if let Some(aspx) = aspx {
        w.write_bits(1, 1)?; // var_codec_mode = ASPX
        if iframe {
            write_aspx_config(w, aspx.settings)?;
        }
        if N <= 5 {
            write_companding_off(w, aspx.settings)?;
        }
    } else {
        // var_codec_mode = SIMPLE；SIMPLE 没有 aspx_config() 和 companding_control()，与 b_iframe 无关。
        w.write_bits(0, 1)?;
    }
    if let Some(lfe) = lfe {
        // mono_data(1)：spec_frontend 隐含为 ASF（TS103190-1:v1.4.1:4.2.6.2）。
        write_sf_info_lfe(w, lfe)?;
        write_sf_data(w, lfe)?;
    }
    for [left, right] in spectra.pairs {
        write_two_channel_data(w, left, right)?;
    }
    w.write_bits(0, 1)?; // var_coding_config
    let [left, right] = spectra.front;
    write_two_channel_data(w, left, right)?;
    write_mono_data(w, spectra.centre)?;
    if let Some(aspx) = aspx {
        let env = CoreElements::new(aspx.envelopes)?;
        for &pair in env.pairs.iter().chain(core::iter::once(env.front)) {
            write_aspx_data_2ch(w, aspx.settings, iframe, pair)?;
        }
        write_aspx_data_1ch(w, aspx.settings, iframe, *env.centre)?;
    }
    Ok(())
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
    write_two_channel_data(w, left, right)?;
    write_two_channel_data(w, left_surround, right_surround)?;
    write_mono_data(w, centre)
}

/// `two_channel_data()`（`TS103190-1:v1.4.1:4.2.6.7` 表 26）：不做 MDCT 立体声处理时 ASF 前端由语法指定，
/// 两个声道依次写 sf_info，再依次写 sf_data。
fn write_two_channel_data(
    w: &mut BitWriter,
    first: &LongFrameSpectrum,
    second: &LongFrameSpectrum,
) -> Result<()> {
    w.write_bool(false)?; // b_enable_mdct_stereo_proc
    write_sf_info(w, first)?;
    write_sf_info(w, second)?;
    write_sf_data(w, first)?;
    write_sf_data(w, second)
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

/// 音频子流的 `metadata`（`TS103190-2:v1.3.1:6.2.7.1`），声道、直接对象与 A-JOC 子集均取 `sus_ver = 1`、`b_alternative = 0`。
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
    write_presentation_fields(&mut w, layout)?;
    w.byte_align();
    w.finish()
}

/// 写到 `loud_corr()` 末尾，由 presentation 子流补齐到字节边界。
fn write_presentation_fields(w: &mut BitWriter, layout: Layout) -> Result<()> {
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
    // M4-1 的动态核心使 pres_ch_mode_core 也为 −1（表 71 与伪代码 26），与 M2 一样只写 b_obj_loud_corr（ADR-0009 第 2 条）。
    match layout {
        Layout::Mono => {}
        Layout::Objects { .. }
        | Layout::Ajoc {
            downmix: AjocDownmix::Dynamic,
            ..
        } => w.write_bool(false)?, // b_obj_loud_corr
        Layout::FiveOne => {
            w.write_bool(false)?; // b_stereo_dmx_coeff
            w.write_bool(false)?; // b_loro_loud_comp
            w.write_bool(false)?; // b_ltrt_loud_comp
        }
        Layout::Ajoc {
            downmix: AjocDownmix::Static,
            ..
        } => {
            w.write_bool(false)?; // b_stereo_dmx_coeff
            w.write_bool(false)?; // b_obj_loud_corr
            w.write_bool(false)?; // b_loud_comp：loud_corr_core_5_X
            w.write_bool(false)?; // b_loud_comp：loud_corr_core_loro 与 loud_corr_core_ltrt
        }
    }
    Ok(())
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
                    AjocDownmix::Static,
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

        fn bit_string(bytes: &[u8]) -> String {
            bytes.iter().map(|byte| format!("{byte:08b}")).collect()
        }

        /// 表 55 中能标示 `objects` 个全带对象（另加至多一路 LFE）的等级：1、2 至多 15 个，3 至多 17 个，7 不限；4–6 为
        /// 保留值（`TS103190-2:v1.3.1:6.3.2.2.3`）。五点核心的 5 个 track 不超过任何等级的上限。
        fn table_55_allows(level: u8, objects: usize) -> bool {
            match level {
                1 | 2 => objects <= 15,
                3 => objects <= 17,
                7 => true,
                _ => false,
            }
        }

        /// 动态核心上混至多 20 个对象（ADR-0018 第 2 条）。16 个起，TOC 在 4 位的 `n_fullband_upmix_signals_minus1 = 15`
        /// 后写 `variable_bits(3)`，即 3 位的对象数减 16 和结束位 0（`TS103190-2:v1.3.1:6.2.1.9`、
        /// `TS103190-1:v1.4.1:4.2.2`），其后的字段整体后移 4 位。`md_compat` 缺省取表 55 的最低等级。期望位串按语法表
        /// 逐字段写出，读回给出同一对象数。
        #[test]
        fn dynamic_core_extends_the_upmix_signal_count() {
            let core = zero_core();
            let write = |objects: usize| {
                write_ajoc_frame(
                    SequenceCounter::FIRST,
                    AjocDownmix::Dynamic,
                    &core,
                    &zero_rows(objects),
                    &oamd(0, objects),
                    16_384,
                )
            };
            for objects in 1..=20 {
                let raw = write(objects).expect("动态核心至多 20 个对象");
                let toc = bit_string(&raw);
                let md_compat = [1, 2, 3, 7]
                    .into_iter()
                    .find(|&level| table_55_allows(level, objects))
                    .expect("等级 7 不限对象数");
                // presentation_version() 之后的 3 位 md_compat。
                assert_eq!(
                    toc.get(25..28),
                    Some(format!("{md_compat:03b}").as_str()),
                    "{objects} 个对象"
                );
                // 动态核心的 n_fullband_upmix_signals_minus1 从第 74 位起。
                let count = if objects < 16 {
                    format!("{:04b}", objects - 1)
                } else {
                    format!("1111{:03b}0", objects - 16)
                };
                let end = 74 + count.len();
                assert_eq!(toc.get(74..end), Some(count.as_str()), "{objects} 个对象");
                // 其后依次是 b_dyn_objects_only = 1、b_sf_multiplier、b_bitrate_info、b_audio_ndot = 1、
                // 2 位 substream_index = 0、b_content_type，以及 substream_index_table 的 n_substreams = 2。
                assert_eq!(toc.get(end..end + 9), Some("100100010"), "{objects} 个对象");
                assert_eq!(
                    ajoc_sample_info(&raw),
                    Some(AjocSampleInfo {
                        downmix: AjocDownmix::Dynamic,
                        core_layout: AjocCoreLayout::Five,
                        objects,
                        independent: true,
                        aspx: false,
                        lfe: false,
                        constant_rate: false,
                        md_compat,
                    })
                );
            }
            assert_eq!(
                write(21),
                Err(Error::UnsupportedObjectCount {
                    objects: 21,
                    max: 20
                })
            );
            assert_eq!(AjocDownmix::Static.max_objects(), MAX_AJOC_OBJECTS);
            assert_eq!(AjocDownmix::Dynamic.max_objects(), MAX_DYNAMIC_AJOC_OBJECTS);
        }

        /// 指定的 `md_compat` 只改变 TOC 中的 3 位，载荷与缺省写法逐位相同；恒定码率的 TOC 多出 3 位 `wait_frames`，
        /// 该字段随之后移。可用的等级按表 55 的对象上限推出，4 是 Dolby 码流的观测值，可用于 1–20 个对象；其余等级
        /// 报告对象数和最低等级（ADR-0018 第 3 条）。
        #[test]
        fn explicit_md_compat_changes_only_the_toc_field() {
            let core = zero_core();
            let dynamic = DynamicCore {
                spectra: &core,
                aspx: None,
                lfe: None,
            };
            for objects in [1, 15, 16, 17, 18, 20] {
                let rows = zero_rows(objects);
                let metadata = oamd(0, objects);
                let minimum = [1, 2, 3, 7]
                    .into_iter()
                    .find(|&level| table_55_allows(level, objects))
                    .expect("等级 7 不限对象数");
                for constant in [false, true] {
                    let write = |md_compat| {
                        if constant {
                            write_unpadded_constant_rate_frame(
                                SequenceCounter::FIRST,
                                dynamic,
                                AjocDryMatrix::dense(&rows),
                                &metadata,
                                FrameLinks::NONE,
                                md_compat,
                            )
                        } else {
                            write_linked_dynamic_ajoc_frame(
                                SequenceCounter::FIRST,
                                dynamic,
                                AjocDryMatrix::dense(&rows),
                                &metadata,
                                16_384,
                                FrameLinks::NONE,
                                md_compat,
                            )
                        }
                    };
                    let reference = bit_string(&write(MdCompat::Minimum).expect("缺省等级"));
                    let at = if constant { 28 } else { 25 };
                    for level in 0..=7 {
                        let result = write(MdCompat::Level(level));
                        if level != 4 && !table_55_allows(level, objects) {
                            assert_eq!(
                                result,
                                Err(Error::UnsupportedMdCompat {
                                    md_compat: level,
                                    objects,
                                    minimum
                                })
                            );
                            continue;
                        }
                        let raw = result.expect("可用的等级");
                        let mut expected = reference.clone();
                        expected.replace_range(at..at + 3, &format!("{level:03b}"));
                        assert_eq!(bit_string(&raw), expected, "{objects} 个对象，等级 {level}");
                        assert_eq!(
                            ajoc_sample_info(&raw),
                            Some(AjocSampleInfo {
                                downmix: AjocDownmix::Dynamic,
                                core_layout: AjocCoreLayout::Five,
                                objects,
                                independent: true,
                                aspx: false,
                                lfe: false,
                                constant_rate: constant,
                                md_compat: level,
                            })
                        );
                    }
                    assert_eq!(
                        reference.get(at..at + 3),
                        Some(format!("{minimum:03b}").as_str())
                    );
                }
            }
        }

        /// 缺省等级与可选等级的完整取值域：动态核心 1–20 个对象逐一核对 0–255，静态核心只写缺省的 1，指定等级报错。
        #[test]
        fn md_compat_levels_resolve_against_table_55() {
            for objects in 1..=MAX_DYNAMIC_AJOC_OBJECTS {
                let minimum = [1, 2, 3, 7]
                    .into_iter()
                    .find(|&level| table_55_allows(level, objects))
                    .expect("等级 7 不限对象数");
                assert_eq!(
                    MdCompat::Minimum.resolve(AjocDownmix::Dynamic, AjocCoreLayout::Five, objects),
                    Ok(minimum)
                );
                for level in 0..=u8::MAX {
                    let expected = if level == 4 || table_55_allows(level, objects) {
                        Ok(level)
                    } else {
                        Err(Error::UnsupportedMdCompat {
                            md_compat: level,
                            objects,
                            minimum,
                        })
                    };
                    assert_eq!(
                        MdCompat::Level(level).resolve(
                            AjocDownmix::Dynamic,
                            AjocCoreLayout::Five,
                            objects
                        ),
                        expected
                    );
                }
            }
            for objects in 1..=MAX_AJOC_OBJECTS {
                assert_eq!(
                    MdCompat::Minimum.resolve(AjocDownmix::Static, AjocCoreLayout::Five, objects),
                    Ok(1)
                );
                for level in [1, 4, 7] {
                    assert_eq!(
                        MdCompat::Level(level).resolve(
                            AjocDownmix::Static,
                            AjocCoreLayout::Five,
                            objects
                        ),
                        Err(Error::MdCompatNeedsDynamicCore)
                    );
                }
            }
            assert_eq!(MdCompat::default(), MdCompat::Minimum);
        }

        /// OAMD 需要前值时写作依赖帧：`b_iframe_global` 和 `b_audio_ndot` 都为 0，第 0 块写出差分标志。
        #[test]
        fn dependent_frames_need_a_previous_frame() {
            let dependent = oamd(1, 2);
            assert_eq!(
                write_ajoc_frame(
                    SequenceCounter::FIRST,
                    AjocDownmix::Static,
                    &zero_core(),
                    &zero_rows(2),
                    &dependent,
                    256
                ),
                Err(Error::FirstFrameNeedsPreroll)
            );
            let counter = SequenceCounter::new(1).expect("合法");
            let frame = write_ajoc_frame(
                counter,
                AjocDownmix::Static,
                &zero_core(),
                &zero_rows(2),
                &dependent,
                256,
            )
            .expect("非首帧可以依赖前帧");
            let independent = write_ajoc_frame(
                counter,
                AjocDownmix::Static,
                &zero_core(),
                &zero_rows(2),
                &oamd(0, 2),
                256,
            )
            .expect("应放得下");
            assert_eq!(toc_sync_flag(&frame, TocRate::Unspecified), Some(false));
            assert_eq!(
                toc_sync_flag(&independent, TocRate::Unspecified),
                Some(true)
            );
            // 两个对象的第 0 块各多 4 个复用和差分标志，定时数据的 sample_offset 另多 6 位。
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
                    AjocDownmix::Static,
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

        /// 动态核心按伪代码 14a 的编码顺序写后方一对、L 与 R、C。各声道的 `reference_scale_factor` 不同，
        /// 从位串能看出顺序。
        #[test]
        fn dynamic_core_writes_the_rear_pair_first() {
            let mut w = BitWriter::new(64).expect("上限合法");
            write_dynamic_core(&mut w, &zero_core(), true, None, None).expect("放得下");
            // 全零谱的 sf_info 为 b_long_frame = 1 与 6 位 max_sfb = 0；sf_data 为 8 位参考比例因子与 b_snf_data_exists = 0。
            let info = "1000000";
            let data = |reference: u8| format!("{reference:08b}0");
            let pair =
                |first: u8, second: u8| format!("0{info}{info}{}{}", data(first), data(second));
            // zero_core() 的 L、R、C、Ls、Rs 依次为 101–105。
            let expected = format!("0{}0{}0{info}{}", pair(104, 105), pair(101, 102), data(103));
            assert_eq!(w.bit_string(), expected);
        }

        /// 动态核心的帧标志由两份 OAMD 共同决定。核心每帧都从采样 0 建立，所以只有上混块依赖历史时才写依赖帧；
        /// 依赖帧中五个核心对象的首块各多写 4 个标志位。
        #[test]
        fn dynamic_frames_share_the_audio_frame_flag() {
            let write = |counter, metadata: &OamdFrame, downmix| {
                write_ajoc_frame(
                    counter,
                    downmix,
                    &zero_core(),
                    &zero_rows(1),
                    metadata,
                    1024,
                )
            };
            let second = SequenceCounter::new(1).expect("合法");
            assert_eq!(
                write(SequenceCounter::FIRST, &oamd(1, 1), AjocDownmix::Dynamic),
                Err(Error::FirstFrameNeedsPreroll)
            );
            let independent = write(second, &oamd(0, 1), AjocDownmix::Dynamic).expect("放得下");
            let dependent = write(second, &oamd(1, 1), AjocDownmix::Dynamic).expect("放得下");
            for (frame, flag) in [(&independent, true), (&dependent, false)] {
                assert_eq!(
                    ajoc_sample_info(frame),
                    Some(AjocSampleInfo {
                        downmix: AjocDownmix::Dynamic,
                        core_layout: AjocCoreLayout::Five,
                        objects: 1,
                        independent: flag,
                        aspx: false,
                        lfe: false,
                        constant_rate: false,
                        md_compat: 1,
                    })
                );
            }
            let audio_bits = |metadata: &OamdFrame, downmix| {
                let core = zero_core();
                let rows = zero_rows(1);
                let core_oamd = dynamic_core_oamd(AjocCoreLayout::Five).expect("核心 OAMD 合法");
                let content = AjocContent {
                    core: &core,
                    core_oamd: (downmix == AjocDownmix::Dynamic).then_some(&core_oamd),
                    dry: AjocDryMatrix::dense(&rows),
                    oamd: metadata,
                    iframe: metadata.is_independent(),
                    aspx: None,
                    lfe: None,
                    links: FrameLinks::NONE,
                };
                let mut w = BitWriter::new(1024).expect("上限合法");
                write_audio_data_ajoc(&mut w, content, 0, ObjectTrim::Disabled).expect("放得下");
                w.bit_len()
            };
            // 静态核心只在上混首块多 4 个复用和差分标志、在 sample_offset 多 6 位；动态核心另在五个核心首块各多 4 位。
            let growth =
                |downmix| audio_bits(&oamd(1, 1), downmix) - audio_bits(&oamd(0, 1), downmix);
            assert_eq!(growth(AjocDownmix::Static), 10);
            assert_eq!(growth(AjocDownmix::Dynamic), 10 + 5 * 4);
        }

        /// 编码器的跨帧写法（ADR-0012 第 4、5 条）：不请求入口的帧写作依赖帧，即使上混 OAMD 能从帧首独立建立状态；
        /// 流首帧不能写作依赖帧，I 帧不能省去任一份 OAMD 的全部块，I 帧也不带时间差分前值。
        #[test]
        fn frame_links_choose_dependent_frames() {
            let core = zero_core();
            let rows = zero_rows(1);
            let second = SequenceCounter::new(1).expect("合法");
            let write = |counter, links| {
                write_linked_dynamic_ajoc_frame(
                    counter,
                    DynamicCore {
                        spectra: &core,
                        aspx: None,
                        lfe: None,
                    },
                    AjocDryMatrix::dense(&rows),
                    &oamd(0, 1),
                    1024,
                    links,
                    MdCompat::Minimum,
                )
            };
            let dependent = FrameLinks {
                entry: false,
                ..FrameLinks::NONE
            };
            let iframe = write(second, FrameLinks::NONE).expect("放得下");
            for (links, flag) in [(FrameLinks::NONE, true), (dependent, false)] {
                let frame = write(second, links).expect("放得下");
                let info = ajoc_sample_info(&frame).expect("A-JOC 帧");
                assert_eq!(info.independent, flag);
            }
            assert_eq!(
                write(SequenceCounter::FIRST, dependent),
                Err(Error::FirstFrameNeedsPreroll)
            );
            let blocks = Err(Error::OamdFieldOutOfRange {
                field: "num_obj_info_blocks",
                value: 0,
            });
            for links in [
                FrameLinks {
                    core_oamd: OamdCoding::Omitted,
                    ..FrameLinks::NONE
                },
                FrameLinks {
                    upmix_oamd: OamdCoding::Omitted,
                    ..FrameLinks::NONE
                },
            ] {
                assert_eq!(write(second, links), blocks);
                assert!(
                    write(
                        second,
                        FrameLinks {
                            entry: false,
                            ..links
                        }
                    )
                    .is_ok()
                );
            }
            let previous = [Some(*rows.first().expect("对象 0"))];
            let with_previous = FrameLinks {
                previous: Some(AjocPrevious {
                    dry: &previous,
                    wet: None,
                    bands: None,
                }),
                ..FrameLinks::NONE
            };
            assert_eq!(write(second, with_previous), Ok(iframe));
        }

        /// 依赖帧的 OAMD 写法只改两份 OAMD 的位数：与同帧的显式写法相比，复用参照相同的五个核心对象和上混对象各省
        /// 22 位，省去全部块时两份 OAMD 各只剩 4 位定时头。时间差分只在依赖帧写 `ajoc_b_nodt = 0` 和逐行的
        /// `diff_type`。
        #[test]
        fn dependent_oamd_codings_shorten_only_the_metadata() {
            let core = zero_core();
            let rows = zero_rows(1);
            let core_oamd = dynamic_core_oamd(AjocCoreLayout::Five).expect("核心 OAMD 合法");
            let metadata = oamd(0, 1);
            let core_previous = core_oamd.blocks().first().expect("一块").objects().to_vec();
            let upmix_previous = metadata.blocks().first().expect("一块").objects().to_vec();
            let previous_dry = [Some(*rows.first().expect("对象 0"))];
            let audio_bits = |iframe: bool, links: FrameLinks<'_>| {
                let content = AjocContent {
                    core: &core,
                    core_oamd: Some(&core_oamd),
                    dry: AjocDryMatrix::dense(&rows),
                    oamd: &metadata,
                    iframe,
                    aspx: None,
                    lfe: None,
                    links,
                };
                let mut w = BitWriter::new(1024).expect("上限合法");
                write_audio_data_ajoc(&mut w, content, 0, ObjectTrim::Disabled).expect("放得下");
                w.bit_len()
            };
            let explicit = audio_bits(false, FrameLinks::NONE);
            assert_eq!(explicit - audio_bits(true, FrameLinks::NONE), 6 * 4);
            let reuse = FrameLinks {
                core_oamd: OamdCoding::Reuse {
                    previous: Some(&core_previous),
                },
                upmix_oamd: OamdCoding::Reuse {
                    previous: Some(&upmix_previous),
                },
                ..FrameLinks::NONE
            };
            assert_eq!(explicit - audio_bits(false, reuse), 6 * 22);
            let omitted = FrameLinks {
                core_oamd: OamdCoding::Omitted,
                upmix_oamd: OamdCoding::Omitted,
                ..FrameLinks::NONE
            };
            // 每份 OAMD 省去一块的 6 位偏移因子和 2 位时长码，以及各对象 38 位的块：核心 5 个、上混 1 个。
            assert_eq!(
                explicit - audio_bits(false, omitted),
                (8 + 5 * 38) + (8 + 38)
            );
            // 一个对象五个零行：每行多一位 diff_type，DT(0) 与 F0(50)、DF(0) 一样各 1 位，等长取频率差分。
            let time = FrameLinks {
                previous: Some(AjocPrevious {
                    dry: &previous_dry,
                    wet: None,
                    bands: None,
                }),
                ..FrameLinks::NONE
            };
            assert_eq!(audio_bits(false, time) - explicit, 5);
        }

        /// A-SPX 核心的依赖帧省略 `aspx_config()` 的 15 位和三个元素的交叉子带偏移各 3 位；两份 OAMD 仍按依赖帧
        /// 多写 30 位，相对独立帧净增 6 位。帧标志仍只由 OAMD 决定。
        #[test]
        fn aspx_dependent_frames_omit_the_configuration() {
            let envelopes =
                [crate::aspx::AspxEnvelope::new(0, 29).expect("索引合法"); AJOC_CORE_CHANNELS];
            let audio_bits = |metadata: &OamdFrame, aspx: bool| {
                let core = zero_core();
                let rows = zero_rows(1);
                let core_oamd = dynamic_core_oamd(AjocCoreLayout::Five).expect("核心 OAMD 合法");
                let content = AjocContent {
                    core: &core,
                    core_oamd: Some(&core_oamd),
                    dry: AjocDryMatrix::dense(&rows),
                    oamd: metadata,
                    iframe: metadata.is_independent(),
                    aspx: aspx.then_some(AspxCore {
                        envelopes: &envelopes,
                        settings: &M4_2_ASPX_SETTINGS,
                    }),
                    lfe: None,
                    links: FrameLinks::NONE,
                };
                let mut w = BitWriter::new(1024).expect("上限合法");
                write_audio_data_ajoc(&mut w, content, 0, ObjectTrim::Disabled).expect("放得下");
                w.bit_len()
            };
            let growth = |aspx| audio_bits(&oamd(1, 1), aspx) - audio_bits(&oamd(0, 1), aspx);
            assert_eq!(growth(false), 30);
            assert_eq!(growth(true), 30 - 15 - 3 * 3);
            let second = SequenceCounter::new(1).expect("合法");
            let frame = write_aspx_ajoc_frame(
                second,
                &zero_core(),
                &envelopes,
                &zero_rows(1),
                &oamd(1, 1),
                1024,
            )
            .expect("放得下");
            assert_eq!(toc_sync_flag(&frame, TocRate::Unspecified), Some(false));
            assert_eq!(
                write_aspx_ajoc_frame(
                    SequenceCounter::FIRST,
                    &zero_core(),
                    &envelopes,
                    &zero_rows(1),
                    &oamd(1, 1),
                    1024
                ),
                Err(Error::FirstFrameNeedsPreroll)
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
                core_oamd: None,
                dry: AjocDryMatrix::dense(&rows),
                oamd: &metadata,
                iframe: true,
                aspx: None,
                lfe: None,
                links: FrameLinks::NONE,
            };
            let layout = Layout::Ajoc {
                downmix: AjocDownmix::Static,
                core_layout: AjocCoreLayout::Five,
                objects: 1,
                independent: true,
                lfe: false,
                md_compat: 1,
            };
            let base = audio_substream(1024, |w| {
                write_audio_data_ajoc(w, content, 0, ObjectTrim::Disabled)
            })
            .expect("放得下")
            .len()
                + presentation_substream(layout, 64).expect("放得下").len();
            let extra = 8192 - base;
            let write = |count| {
                write_ajoc_frame(
                    SequenceCounter::FIRST,
                    AjocDownmix::Static,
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

    /// ADR-0011 的恒定码率：TOC 的 `wait_frames` 与帧尾的 `fill_area`。
    #[cfg(feature = "ajoc-tables")]
    mod constant_rate {
        use super::*;
        use crate::oamd::tests::{at, props};
        use crate::oamd::{OamdBlock, ObjectGain};

        fn zero_core() -> [LongFrameSpectrum; AJOC_CORE_CHANNELS] {
            [126; AJOC_CORE_CHANNELS].map(LongFrameSpectrum::zero)
        }

        fn rows() -> Vec<AjocDryRow> {
            vec![[[60; AJOC_PARAMETER_BANDS]; AJOC_CORE_CHANNELS]]
        }

        fn centre() -> OamdFrame {
            let block = OamdBlock::new(0, 0, vec![props(ObjectGain::UNITY, at(31, 0, 0))]);
            OamdFrame::new(0, vec![block.expect("块合法")]).expect("帧合法")
        }

        fn bits(bytes: &[u8]) -> String {
            bytes.iter().map(|byte| format!("{byte:08b}")).collect()
        }

        /// 固定量化与恒定码率各写一帧，`frame_bytes` 为 `None` 时不填充。
        fn frames(frame_bytes: Option<usize>) -> (Vec<u8>, Vec<u8>) {
            let spectra = zero_core();
            let core = DynamicCore {
                spectra: &spectra,
                aspx: None,
                lfe: None,
            };
            let fixed = write_dynamic_ajoc_frame(
                SequenceCounter::FIRST,
                core,
                AjocDryMatrix::dense(&rows()),
                &centre(),
                1024,
            )
            .expect("放得下");
            let cbr = match frame_bytes {
                None => write_unpadded_constant_rate_frame(
                    SequenceCounter::FIRST,
                    core,
                    AjocDryMatrix::dense(&rows()),
                    &centre(),
                    FrameLinks::NONE,
                    MdCompat::Minimum,
                ),
                Some(bytes) => write_constant_rate_ajoc_frame(
                    SequenceCounter::FIRST,
                    core,
                    AjocDryMatrix::dense(&rows()),
                    &centre(),
                    bytes,
                ),
            }
            .expect("放得下");
            (fixed, cbr)
        }

        /// 序号后的 `b_wait_frames = 1`、`wait_frames = 000`，其余 TOC 字段逐位相同，子流逐字节相同。
        #[test]
        fn toc_declares_wait_frames_zero_before_the_same_substreams() {
            let (fixed, cbr) = frames(None);
            let (fixed_info, fixed_payload) = ajoc_sample_layout(&fixed).expect("可读回");
            let (cbr_info, cbr_payload) = ajoc_sample_layout(&cbr).expect("可读回");
            assert!(!fixed_info.constant_rate && cbr_info.constant_rate);
            assert_eq!(
                AjocSampleInfo {
                    constant_rate: false,
                    ..cbr_info
                },
                fixed_info
            );
            let (fixed_bits, cbr_bits) = (bits(&fixed), bits(&cbr));
            assert_eq!(cbr_bits.get(..12), fixed_bits.get(..12));
            assert_eq!(fixed_bits.get(12..13), Some("0"));
            assert_eq!(cbr_bits.get(12..16), Some("1000"));
            // 两个 TOC 只差这 3 位，对齐填充都是零，按较短的一方比较其余各位。
            let rest = (fixed_payload.start * 8 - 13).min(cbr_payload.start * 8 - 16);
            assert_eq!(cbr_bits.get(16..16 + rest), fixed_bits.get(13..13 + rest));
            assert_eq!(fixed_payload.end, fixed.len());
            assert_eq!(cbr_payload.end, cbr.len());
            assert_eq!(cbr.get(cbr_payload), fixed.get(fixed_payload));
            assert_eq!(toc_sync_flag(&cbr, TocRate::Constant), Some(true));
        }

        #[test]
        fn frames_are_padded_with_zeros_to_their_size() {
            let (_, unpadded) = frames(None);
            let (_, padded) = frames(Some(600));
            assert_eq!(padded.len(), 600);
            let (_, payload) = ajoc_sample_layout(&padded).expect("可读回");
            assert_eq!(padded.get(..payload.end), Some(unpadded.as_slice()));
            assert!(
                padded
                    .get(payload.end..)
                    .expect("帧尾")
                    .iter()
                    .all(|&b| b == 0)
            );
            let (_, exact) = frames(Some(unpadded.len()));
            assert_eq!(exact, unpadded);
            let short = unpadded.len().checked_sub(1).expect("非空");
            let spectra = zero_core();
            let core = DynamicCore {
                spectra: &spectra,
                aspx: None,
                lfe: None,
            };
            assert_eq!(
                write_constant_rate_ajoc_frame(
                    SequenceCounter::FIRST,
                    core,
                    AjocDryMatrix::dense(&rows()),
                    &centre(),
                    short
                ),
                Err(Error::ConstantRateFrameTooLarge {
                    bytes: unpadded.len(),
                    frame_bytes: short,
                })
            );
            assert_eq!(
                write_constant_rate_ajoc_frame(
                    SequenceCounter::FIRST,
                    core,
                    AjocDryMatrix::dense(&rows()),
                    &centre(),
                    usize::MAX
                ),
                Err(Error::OutputAllocationFailed { bytes: usize::MAX })
            );
        }

        /// 填充必须为零，且只出现在恒定码率帧中。`wait_frames` 非零的 ABR、VBR 声明不在本子集内。
        #[test]
        fn readers_reject_other_fill_and_rate_signalling() {
            let (mut fixed, mut padded) = frames(Some(600));
            assert!(ajoc_sample_info(&padded).is_some());
            *padded.last_mut().expect("非空") = 1;
            assert_eq!(ajoc_sample_info(&padded), None);
            fixed.push(0);
            assert_eq!(ajoc_sample_info(&fixed), None);
            let (_, mut abr) = frames(None);
            // 第 13–15 位是 wait_frames，位于第 1 字节的低 3 位。
            *abr.get_mut(1).expect("TOC") |= 0b001;
            assert_eq!(toc_sync_flag(&abr, TocRate::Constant), None);
            assert_eq!(ajoc_sample_info(&abr), None);
        }
    }

    /// ADR-0012 M7-1：参数带数、稀疏矩阵与对象缺席的 `ajoc()`。读回用到 ASF 的测试读位器。
    #[cfg(all(feature = "spec-tables", feature = "ajoc-tables"))]
    pub(crate) mod ajoc_parameters {
        use sha2::{Digest, Sha256};

        use super::*;
        use crate::ajoc::{
            AJOC_HCB_DRY_COARSE_DF, AJOC_HCB_DRY_COARSE_DT, AJOC_HCB_DRY_COARSE_F0,
            AJOC_HCB_DRY_FINE_DF, AJOC_HCB_DRY_FINE_DT, AJOC_HCB_DRY_FINE_F0,
            AJOC_HCB_WET_COARSE_DF, AJOC_HCB_WET_COARSE_DT, AJOC_HCB_WET_COARSE_F0,
            AJOC_HCB_WET_FINE_DF, AJOC_HCB_WET_FINE_DT, AJOC_HCB_WET_FINE_F0,
        };
        use crate::asf::tests::{Reader, read_codeword};

        /// 从 `ajoc(5, N)` 读出的写法与还原后的 dry、wet 索引。
        #[derive(Debug, Clone, PartialEq, Eq)]
        pub(crate) struct ReadAjoc {
            /// 按伪代码 16 还原的各行，以细量化索引表示：粗量化的第 q 级记为 2q（ADR-0013 第 2 条）。稀疏矩阵省略的行、
            /// 缺席对象和所写带数之外的项都记为中点 50。
            pub(crate) rows: Vec<AjocDryRow>,
            /// 各对象的 `ajoc_object_present`。
            pub(crate) present: Vec<bool>,
            /// 存在对象的 `ajoc_num_bands_code`。
            pub(crate) bands_codes: Vec<Option<u8>>,
            /// 存在对象的 `ajoc_quant_select`。
            pub(crate) quantizations: Vec<Option<AjocQuantization>>,
            /// 稀疏矩阵对象的 `ajoc_mix_mtx_dry_present`。
            pub(crate) masks: Vec<Option<[bool; AJOC_CORE_CHANNELS]>>,
            /// `ajoc_data()` 中 `ajoc_b_nodt` 之后全部 dry 码字的位数，含各行的 `diff_type`。
            pub(crate) dry_bits: usize,
            /// `ajoc_b_nodt`。
            pub(crate) no_time_differential: bool,
            /// 按时间差分还原的行数，含第二个数据点。
            pub(crate) time_rows: usize,
            /// 第二个数据点，`ajoc_num_dpoints = 1` 时为 `None`（ADR-0014 第 2 条）。
            pub(crate) second: Option<ReadSecondPoint>,
            /// 各去相关器的 `ajoc_decorr_enable`，个数为 `ajoc_num_decorr`。
            pub(crate) decorrelators: Vec<bool>,
            /// 第一个数据点按伪代码 16 还原的 wet 行，以细量化索引表示：粗量化的第 q 级记为 2q。稀疏矩阵省略的行、
            /// 缺席对象和所写去相关器与带数之外的项都记为中点 20。
            pub(crate) wet_rows: Vec<AjocWetRow>,
            /// 稀疏矩阵对象的 `ajoc_mix_mtx_wet_present`；未启用和超出 `ajoc_num_decorr` 的去相关器记为假。
            pub(crate) wet_masks: Vec<Option<[bool; AJOC_MAX_DECORRELATORS]>>,
            /// 全部 wet 码字的位数，含各行的 `diff_type`。
            pub(crate) wet_bits: usize,
            /// 按时间差分还原的 wet 行数，含第二个数据点。
            pub(crate) wet_time_rows: usize,
        }

        /// 第二个数据点的起始时隙和还原的各行。
        #[derive(Debug, Clone, PartialEq, Eq)]
        pub(crate) struct ReadSecondPoint {
            /// `ajoc_start_pos`。
            pub(crate) start: u8,
            /// 同 [`ReadAjoc::rows`]。
            pub(crate) rows: Vec<AjocDryRow>,
            /// 按时间差分、即对第一个数据点还原的 dry 行数。
            pub(crate) time_rows: usize,
            /// 同 [`ReadAjoc::wet_rows`]。
            pub(crate) wet_rows: Vec<AjocWetRow>,
        }

        impl ReadAjoc {
            /// 最后一个数据点的各 dry 行，即伪代码 16 留给下一帧的 `mtx_dry_q_prev`。
            pub(crate) fn last_rows(&self) -> &[AjocDryRow] {
                self.second
                    .as_ref()
                    .map_or(&self.rows, |second| &second.rows)
            }

            /// 最后一个数据点的各 wet 行，即伪代码 16 留给下一帧的 `mtx_wet_q_prev`。
            pub(crate) fn last_wet_rows(&self) -> &[AjocWetRow] {
                self.second
                    .as_ref()
                    .map_or(&self.wet_rows, |second| &second.wet_rows)
            }
        }

        /// 读依赖帧的 `ajoc()` 时，第 `object` 个对象 `matrix` 子矩阵的第 `row` 行（dry 为核心声道，wet 为去相关器）
        /// 用了时间差分，读端却没有该对象的前值。
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub(crate) struct MissingPrevious {
            pub(crate) object: usize,
            pub(crate) matrix: AjocMatrix,
            pub(crate) row: usize,
        }

        /// 读端此前还原的各对象索引，即上一帧最后一个数据点，以细量化索引表示；`None` 项表示该对象没有前值。
        #[derive(Debug, Clone, Copy)]
        pub(crate) struct ReadPrevious<'a> {
            pub(crate) dry: &'a [Option<AjocDryRow>],
            /// `None` 表示读端没有 wet 前值。
            pub(crate) wet: Option<&'a [Option<AjocWetRow>]>,
            /// 上一帧各对象的 `ajoc_num_bands_code`（[`ReadAjoc::bands_codes`]），前值的行按此带数给出。`None` 表示与本帧
            /// 相同。给出时断言带数改变的对象不对上一帧做时间差分（ADR-0016 第 3 条）。
            pub(crate) bands: Option<&'a [Option<u8>]>,
        }

        /// 一种矩阵与量化方式的 F0、DF、DT 码本，等级数 nquant、DT 的 cb_off、码值换成细量化索引的倍数和细量化零点
        /// （`get_ajoc_hcb()`，`TS103190-2:v1.3.1:5.7.3.2` 伪代码 16、`TS103190-2:v1.3.1:6.3.6.5.2` 伪代码 27）。
        struct RowBooks {
            f0: &'static [(u8, u32)],
            df: &'static [(u8, u32)],
            dt: &'static [(u8, u32)],
            levels: usize,
            offset: usize,
            scale: usize,
            zero: u8,
        }

        fn row_books(matrix: AjocMatrix, quantization: AjocQuantization) -> RowBooks {
            let books = |f0: &crate::ajoc::AjocCodebook,
                         df: &crate::ajoc::AjocCodebook,
                         dt: &crate::ajoc::AjocCodebook,
                         levels: usize,
                         scale: usize,
                         zero: u8| RowBooks {
                f0: f0.codes,
                df: df.codes,
                dt: dt.codes,
                levels,
                offset: levels.checked_sub(1).expect("nquant 不为零"),
                scale,
                zero,
            };
            match (matrix, quantization) {
                (AjocMatrix::Dry, AjocQuantization::Coarse) => books(
                    &AJOC_HCB_DRY_COARSE_F0,
                    &AJOC_HCB_DRY_COARSE_DF,
                    &AJOC_HCB_DRY_COARSE_DT,
                    51,
                    2,
                    50,
                ),
                (AjocMatrix::Dry, AjocQuantization::Fine) => books(
                    &AJOC_HCB_DRY_FINE_F0,
                    &AJOC_HCB_DRY_FINE_DF,
                    &AJOC_HCB_DRY_FINE_DT,
                    101,
                    1,
                    50,
                ),
                (AjocMatrix::Wet, AjocQuantization::Coarse) => books(
                    &AJOC_HCB_WET_COARSE_F0,
                    &AJOC_HCB_WET_COARSE_DF,
                    &AJOC_HCB_WET_COARSE_DT,
                    21,
                    2,
                    20,
                ),
                (AjocMatrix::Wet, AjocQuantization::Fine) => books(
                    &AJOC_HCB_WET_FINE_F0,
                    &AJOC_HCB_WET_FINE_DF,
                    &AJOC_HCB_WET_FINE_DT,
                    41,
                    1,
                    20,
                ),
            }
        }

        /// 读一行 `ajoc_huff_data`（`TS103190-2:v1.3.1:6.2.5.5`），按伪代码 16 还原所写的 `bands` 项为细量化索引，
        /// 其余项为零点。返回还原的行和是否用了时间差分。`earlier` 是时间差分的前值，以细量化索引表示；用到时间
        /// 差分却没有前值时返回 `None`。`b_dfonly` 时不读 `diff_type`；`ajoc_b_nodt = 1` 时断言不出现时间差分。
        fn read_row(
            reader: &mut Reader<'_>,
            books: &RowBooks,
            bands: usize,
            b_dfonly: bool,
            no_time_differential: bool,
            earlier: Option<&[u8; AJOC_PARAMETER_BANDS]>,
        ) -> Option<([u8; AJOC_PARAMETER_BANDS], bool)> {
            let fine = |q: usize| {
                assert!(q < books.levels, "还原的码值小于 nquant");
                q.checked_mul(books.scale)
                    .and_then(|q| u8::try_from(q).ok())
                    .expect("细量化索引不超过 100")
            };
            let mut values = [books.zero; AJOC_PARAMETER_BANDS];
            if !b_dfonly && reader.bits(1) == 1 {
                assert!(
                    !no_time_differential,
                    "ajoc_b_nodt = 1 时不用时间差分（ADR-0007 第 3 条）"
                );
                // 时间差分：DT 码字序号减 cb_off，加到前值的码值上，不取模（伪代码 16）。
                let earlier = earlier?;
                for (value, &before) in values.iter_mut().zip(earlier).take(bands) {
                    let before = usize::from(before);
                    assert!(before.is_multiple_of(books.scale), "前值是本量化方式的级");
                    let index = read_codeword(reader, books.dt);
                    let q = before
                        .checked_div(books.scale)
                        .and_then(|q| q.checked_add(index))
                        .and_then(|q| q.checked_sub(books.offset))
                        .expect("还原的码值不小于 0");
                    *value = fine(q);
                }
                return Some((values, true));
            }
            // 首带用 F0，其后各带的 DF 差分按 nquant 取模（伪代码 16）。
            let mut bands_left = values.iter_mut().take(bands);
            let mut q = read_codeword(reader, books.f0);
            *bands_left.next().expect("至少一个参数带") = fine(q);
            for value in bands_left {
                let delta = read_codeword(reader, books.df);
                q = q
                    .checked_add(delta)
                    .and_then(|q| q.checked_rem(books.levels))
                    .expect("两项均小于 nquant");
                *value = fine(q);
            }
            Some((values, false))
        }

        /// 按 `TS103190-2:v1.3.1:6.2.5.2`、`TS103190-2:v1.3.1:6.2.5.3` 的语法独立读 `ajoc(5, objects)`。只接受本子集
        /// 的取值：`ajoc_b_nodt = 1`，第一个数据点从时隙 0 起，可有第二个数据点，均一步切换；可有去相关器与 wet 行，
        /// 量化可为粗量化或细量化。
        pub(crate) fn read_ajoc(reader: &mut Reader<'_>, objects: usize) -> ReadAjoc {
            let read = read_ajoc_parameters(reader, objects, None).expect("b_dfonly 不需要前值");
            assert!(read.no_time_differential, "ajoc_b_nodt");
            read
        }

        /// 同 [`read_ajoc_parameters`]，只给出 dry 前值：wet 行用到时间差分时返回 [`MissingPrevious`]。
        pub(crate) fn read_linked_ajoc(
            reader: &mut Reader<'_>,
            objects: usize,
            previous: Option<&[Option<AjocDryRow>]>,
        ) -> core::result::Result<ReadAjoc, MissingPrevious> {
            read_ajoc_parameters(
                reader,
                objects,
                previous.map(|dry| ReadPrevious {
                    dry,
                    wet: None,
                    bands: None,
                }),
            )
        }

        /// 同 [`read_ajoc`]，也接受依赖帧的 `ajoc_b_nodt = 0`：各行先读 `diff_type`，时间差分按伪代码 16 加到前值上，
        /// 不取模（`TS103190-2:v1.3.1:5.7.3.2`）。`previous` 是读端此前还原的各对象索引，`None` 表示没有前值，例如从
        /// 非入口帧冷启。用到缺少的前值时返回 [`MissingPrevious`]。伪代码 16 的前值是上一帧的码值，本读端只核对整条流
        /// 同一量化方式的情形，粗量化时取前值的一半。
        ///
        /// 第二个数据点总读 `diff_type`（`b_dfonly` 只用于第 0 个数据点），时间差分的前值是同一帧第一个数据点的同一行
        /// （伪代码 16 在每个数据点之后更新 `mtx_dry_q_prev` 与 `mtx_wet_q_prev`）。`ajoc_b_nodt = 1` 时按
        /// ADR-0007 第 3 条的保守读法断言不出现时间差分。
        pub(crate) fn read_ajoc_parameters(
            reader: &mut Reader<'_>,
            objects: usize,
            previous: Option<ReadPrevious<'_>>,
        ) -> core::result::Result<ReadAjoc, MissingPrevious> {
            let decorrelator_count = usize::try_from(reader.bits(3)).expect("3 位"); // ajoc_num_decorr
            let decorrelators: Vec<bool> = (0..decorrelator_count)
                .map(|_| reader.bits(1) == 1)
                .collect();
            let present: Vec<bool> = (0..objects).map(|_| reader.bits(1) == 1).collect();
            // ajoc_data_point_info()（6.2.5.4）：一或两个数据点，第一个从时隙 0 起，均一步切换。
            let points = usize::try_from(reader.bits(2)).expect("2 位");
            assert!(matches!(points, 1 | 2), "ajoc_num_dpoints");
            let starts: Vec<u8> = (0..points)
                .map(|_| {
                    let start = u8::try_from(reader.bits(5)).expect("5 位");
                    assert_eq!(reader.bits(6), 0, "ajoc_ramp_len_minus1：一步切换");
                    start
                })
                .collect();
            assert_eq!(starts.first(), Some(&0), "第一个数据点从时隙 0 起");
            assert!(starts.is_sorted_by(|a, b| a < b), "起始时隙递增");
            let mut bands_codes = vec![None; objects];
            let mut quantizations = vec![None; objects];
            let mut masks = vec![None; objects];
            let mut wet_masks = vec![None; objects];
            for ((((code, quantization), mask), wet_mask), _) in bands_codes
                .iter_mut()
                .zip(&mut quantizations)
                .zip(&mut masks)
                .zip(&mut wet_masks)
                .zip(&present)
                .filter(|(_, present)| **present)
            {
                *code = Some(u8::try_from(reader.bits(3)).expect("3 位"));
                // ajoc_quant_select（表 79），dry 与 wet 共用。
                *quantization = Some(if reader.bits(1) == 1 {
                    AjocQuantization::Coarse
                } else {
                    AjocQuantization::Fine
                });
                if reader.bits(1) == 1 {
                    *mask = Some(core::array::from_fn(|_| reader.bits(1) == 1));
                    // 未启用的去相关器不写 ajoc_mix_mtx_wet_present，记为 0。
                    let mut present = [false; AJOC_MAX_DECORRELATORS];
                    for (present, &enabled) in present.iter_mut().zip(&decorrelators) {
                        *present = enabled && reader.bits(1) == 1;
                    }
                    *wet_mask = Some(present);
                }
            }
            let no_time_differential = reader.bits(1) == 1; // ajoc_b_nodt
            // 各数据点逐对象的行。
            let mut rows =
                vec![vec![[[50; AJOC_PARAMETER_BANDS]; AJOC_CORE_CHANNELS]; objects]; points];
            let mut wet_rows =
                vec![vec![[[20; AJOC_PARAMETER_BANDS]; AJOC_MAX_DECORRELATORS]; objects]; points];
            let mut time_rows = vec![0_usize; points];
            let mut wet_time_rows = 0_usize;
            let mut dry_bits = 0_usize;
            let mut wet_bits = 0_usize;
            for (object, (((code, quantization), mask), wet_mask)) in bands_codes
                .iter()
                .zip(&quantizations)
                .zip(&masks)
                .zip(&wet_masks)
                .enumerate()
            {
                let (Some(code), Some(quantization)) = (code, quantization) else {
                    continue;
                };
                let bands = *[23, 15, 12, 9, 7, 5, 3, 1]
                    .get(usize::from(*code))
                    .expect("表 78 的码值");
                let dry_books = row_books(AjocMatrix::Dry, *quantization);
                let wet_books = row_books(AjocMatrix::Wet, *quantization);
                for point in 0..points {
                    // b_dfonly = (dp == 0 && ajoc_b_nodt)：否则各行先读 diff_type（6.2.5.5）。
                    let b_dfonly = point == 0 && no_time_differential;
                    for channel in 0..AJOC_CORE_CHANNELS {
                        if mask.is_some_and(|mask| !mask.get(channel).expect("五路")) {
                            continue;
                        }
                        // 第 0 个数据点的前值来自上一帧，其后的数据点以本帧第一个数据点为前值。
                        let earlier = if point == 0 {
                            previous
                                .and_then(|previous| previous.dry.get(object)?.as_ref())
                                .map(|row| *row.get(channel).expect("五路"))
                        } else {
                            rows.first()
                                .and_then(|rows| rows.get(object))
                                .map(|row| *row.get(channel).expect("五路"))
                        };
                        let before = reader.tell();
                        let (values, time) = read_row(
                            reader,
                            &dry_books,
                            bands,
                            b_dfonly,
                            no_time_differential,
                            earlier.as_ref(),
                        )
                        .ok_or(MissingPrevious {
                            object,
                            matrix: AjocMatrix::Dry,
                            row: channel,
                        })?;
                        dry_bits = dry_bits
                            .checked_add(reader.tell().checked_sub(before).expect("位置递增"))
                            .expect("不溢出");
                        if time && point == 0 {
                            assert_same_bands(previous, object, *code);
                        }
                        *rows
                            .get_mut(point)
                            .and_then(|rows| rows.get_mut(object))
                            .and_then(|row| row.get_mut(channel))
                            .expect("数据点、对象和核心声道") = values;
                        if time {
                            let count = time_rows.get_mut(point).expect("数据点");
                            *count = count.checked_add(1).expect("不溢出");
                        }
                    }
                    // 稠密矩阵写全部 ajoc_num_decorr 行，不看 ajoc_decorr_enable（6.2.5.3）。
                    for decorrelator in 0..decorrelator_count {
                        if wet_mask.is_some_and(|mask| !mask.get(decorrelator).expect("至多七个"))
                        {
                            continue;
                        }
                        let earlier = if point == 0 {
                            previous
                                .and_then(|previous| previous.wet?.get(object)?.as_ref())
                                .map(|row| *row.get(decorrelator).expect("至多七个"))
                        } else {
                            wet_rows
                                .first()
                                .and_then(|rows| rows.get(object))
                                .map(|row| *row.get(decorrelator).expect("至多七个"))
                        };
                        let before = reader.tell();
                        let (values, time) = read_row(
                            reader,
                            &wet_books,
                            bands,
                            b_dfonly,
                            no_time_differential,
                            earlier.as_ref(),
                        )
                        .ok_or(MissingPrevious {
                            object,
                            matrix: AjocMatrix::Wet,
                            row: decorrelator,
                        })?;
                        wet_bits = wet_bits
                            .checked_add(reader.tell().checked_sub(before).expect("位置递增"))
                            .expect("不溢出");
                        if time && point == 0 {
                            assert_same_bands(previous, object, *code);
                        }
                        *wet_rows
                            .get_mut(point)
                            .and_then(|rows| rows.get_mut(object))
                            .and_then(|row| row.get_mut(decorrelator))
                            .expect("数据点、对象和去相关器") = values;
                        if time {
                            wet_time_rows = wet_time_rows.checked_add(1).expect("不溢出");
                        }
                    }
                }
            }
            let mut points = starts.into_iter().zip(rows).zip(time_rows).zip(wet_rows);
            let (((_, rows), first_time_rows), wet_rows) = points.next().expect("至少一个数据点");
            let second =
                points
                    .next()
                    .map(|(((start, rows), time_rows), wet_rows)| ReadSecondPoint {
                        start,
                        rows,
                        time_rows,
                        wet_rows,
                    });
            Ok(ReadAjoc {
                rows,
                present,
                bands_codes,
                quantizations,
                masks,
                dry_bits,
                no_time_differential,
                time_rows: first_time_rows
                    .checked_add(second.as_ref().map_or(0, |second| second.time_rows))
                    .expect("不溢出"),
                second,
                decorrelators,
                wet_rows,
                wet_masks,
                wet_bits,
                wet_time_rows,
            })
        }

        /// 第 0 个数据点对上一帧做了时间差分：给出上一帧的带数时，须与本帧该对象的带数相同（ADR-0016 第 3 条）。
        fn assert_same_bands(previous: Option<ReadPrevious<'_>>, object: usize, code: u8) {
            if let Some(codes) = previous.and_then(|previous| previous.bands) {
                assert_eq!(
                    codes.get(object),
                    Some(&Some(code)),
                    "对象 {object} 的带数与上一帧不同，不能对上一帧做时间差分"
                );
            }
        }

        /// 只有 dry 前值的时间差分参照。
        fn dry_previous(dry: &[Option<AjocDryRow>]) -> AjocPrevious<'_> {
            AjocPrevious {
                dry,
                wet: None,
                bands: None,
            }
        }

        /// 与 tools/check_ajoc_huffman.py 相同的构造：对象 o、核心列 c、参数带 b 取 (13o + 31c + 7b + 5) mod 101。
        /// `zero_rows` 列出的行和所写带数之外的项取 50。
        fn formula_rows(
            objects: usize,
            bands: usize,
            zero_rows: &[(usize, &[usize])],
        ) -> Vec<AjocDryRow> {
            quantized_rows(AjocQuantization::Fine, objects, bands, zero_rows)
        }

        /// 量化方式的等级数 nquant 与码值换成细量化索引的倍数：粗量化第 q 级即细量化第 2q 级（ADR-0013 第 2 条）。
        fn levels_and_scale(quantization: AjocQuantization) -> (usize, usize) {
            match quantization {
                AjocQuantization::Coarse => (51, 2),
                AjocQuantization::Fine => (101, 1),
            }
        }

        /// 同 [`formula_rows`]，按 `quantization` 的等级数 nquant 取码值 (13o + 31c + 7b + 5) mod nquant，再以细量化
        /// 索引表示。零行和所写带数之外的项仍为 50，即两种量化的中点。
        fn quantized_rows(
            quantization: AjocQuantization,
            objects: usize,
            bands: usize,
            zero_rows: &[(usize, &[usize])],
        ) -> Vec<AjocDryRow> {
            let (levels, scale) = levels_and_scale(quantization);
            let value = |o: usize, c: usize, b: usize| {
                let sum = [(13, o), (31, c), (7, b)]
                    .into_iter()
                    .try_fold(5_usize, |sum, (k, v)| sum.checked_add(v.checked_mul(k)?))
                    .expect("小值");
                sum.checked_rem(levels)
                    .and_then(|code| code.checked_mul(scale))
                    .and_then(|index| u8::try_from(index).ok())
                    .expect("不超过 100")
            };
            (0..objects)
                .map(|o| {
                    core::array::from_fn(|c| {
                        let zero = zero_rows
                            .iter()
                            .any(|&(object, channels)| object == o && channels.contains(&c));
                        core::array::from_fn(|b| {
                            if zero || b >= bands {
                                50
                            } else {
                                value(o, c, b)
                            }
                        })
                    })
                })
                .collect()
        }

        /// 原型的一个用例：标签、dry 索引、参数带数、是否允许稀疏矩阵、缺席标志。
        type Case = (String, Vec<AjocDryRow>, usize, bool, Vec<bool>);

        /// 原型的 13 个用例。
        fn cases() -> Vec<Case> {
            let all: &[usize] = &[0, 1, 2, 3, 4];
            let mut cases: Vec<_> = [23, 15, 12, 9, 7, 5, 3, 1]
                .into_iter()
                .map(|bands| {
                    let label = format!("bands-{bands}");
                    (
                        label,
                        formula_rows(2, bands, &[]),
                        bands,
                        false,
                        vec![false; 2],
                    )
                })
                .collect();
            cases.extend([
                (
                    "sparse-23".to_owned(),
                    formula_rows(3, 23, &[(0, &[1, 2, 3, 4]), (1, &[2])]),
                    23,
                    true,
                    vec![false; 3],
                ),
                (
                    "sparse-5".to_owned(),
                    formula_rows(2, 5, &[(0, &[4]), (1, &[3, 4])]),
                    5,
                    true,
                    vec![false; 2],
                ),
                (
                    "sparse-1".to_owned(),
                    formula_rows(2, 1, &[(0, all)]),
                    1,
                    true,
                    vec![false; 2],
                ),
                (
                    "dense-23".to_owned(),
                    formula_rows(2, 23, &[(0, &[1, 2, 3, 4])]),
                    23,
                    false,
                    vec![false; 2],
                ),
                (
                    "absent-7".to_owned(),
                    formula_rows(3, 7, &[(1, all), (2, all)]),
                    7,
                    true,
                    vec![false, true, false],
                ),
            ]);
            cases
        }

        /// 表 78 的八种带数依次对应码值 0–7，其他带数报错。
        #[test]
        fn band_counts_follow_table_78() {
            for (code, bands) in [23, 15, 12, 9, 7, 5, 3, 1].into_iter().enumerate() {
                let value = AjocBands::new(bands).expect("表 78 的带数");
                assert_eq!((value.count(), usize::from(value.code())), (bands, code));
            }
            assert_eq!(AjocBands::default(), AjocBands::FULL);
            assert_eq!(AjocBands::FULL.count(), AJOC_PARAMETER_BANDS);
            for bands in [0, 2, 4, 6, 22, 24] {
                assert_eq!(
                    AjocBands::new(bands),
                    Err(Error::UnsupportedAjocBandCount { bands })
                );
            }
        }

        /// 13 个用例的 `ajoc()` 与测试外原型 `tools/check_ajoc_huffman.py` 逐位相同（ADR-0012 第 7 条）。独立读回后，
        /// 各行与输入相同，dry 位数与编码记录的口径一致。每个零行省 nb 位，省下的位数多于 5 才写稀疏矩阵。
        #[test]
        fn the_ajoc_syntax_matches_the_independent_prototype() {
            const BITS: [(&str, usize); 13] = [
                ("bands-23", 1932),
                ("bands-15", 1292),
                ("bands-12", 1052),
                ("bands-9", 812),
                ("bands-7", 652),
                ("bands-5", 492),
                ("bands-3", 332),
                ("bands-1", 172),
                ("sparse-23", 1937),
                ("sparse-5", 364),
                ("sparse-1", 98),
                ("dense-23", 1262),
                ("absent-7", 354),
            ];
            const SHA256: &str = "110cd5b86cf31b88f9245977e2e8e5f49aafa2a308a4b6d7e0df08b83d807977";

            let mut hasher = Sha256::new();
            let mut masks = Vec::new();
            for ((label, rows, bands, sparse, absent), (expected, bit_len)) in
                cases().into_iter().zip(BITS)
            {
                assert_eq!(label, expected);
                let matrix = AjocDryMatrix {
                    rows: &rows,
                    bands: AjocBands::new(bands).expect("表 78 的带数"),
                    sparse,
                    absent: Some(&absent),
                    quantization: AjocQuantization::Fine,
                    second: None,
                    wet: None,
                    reduce_bands: false,
                };
                let mut w = BitWriter::new(1024).expect("上限合法");
                write_ajoc(&mut w, matrix, 0, None).expect("可写");
                let bits = w.bit_string();
                assert_eq!(bits.len(), bit_len, "{label}");
                hasher.update(format!("{label}:{bits}\n"));
                w.byte_align();
                let bytes = w.finish().expect("已对齐");
                let read = read_ajoc(&mut Reader::new(&bytes), rows.len());
                assert_eq!(read.rows, rows, "{label}");
                let present: Vec<_> = absent.iter().map(|absent| !absent).collect();
                assert_eq!(read.present, present, "{label}");
                // 控制字段：去相关器数、存在标志、数据点信息、每个存在对象 5 位配置、稀疏掩码和 ajoc_b_nodt。
                let present_objects = present.iter().filter(|&&present| present).count();
                let sparse_objects = read.masks.iter().flatten().count();
                let control: usize = [
                    3,
                    rows.len(),
                    13,
                    present_objects.checked_mul(5).expect("小值"),
                    sparse_objects.checked_mul(5).expect("小值"),
                    1,
                ]
                .into_iter()
                .sum();
                assert_eq!(control.checked_add(read.dry_bits), Some(bit_len), "{label}");
                assert!(
                    read.bands_codes
                        .iter()
                        .flatten()
                        .all(|&code| code == matrix.bands.code())
                );
                assert_eq!(
                    read.dry_bits,
                    matrix.dry_bits(None).expect("可计"),
                    "{label}"
                );
                masks.push((label, read.masks));
            }
            assert_eq!(format!("{:x}", hasher.finalize()), SHA256);
            let mask = |label: &str| {
                masks
                    .iter()
                    .find(|(name, _)| name == label)
                    .map(|(_, masks)| masks.clone())
                    .expect("用例")
            };
            assert_eq!(
                mask("sparse-23"),
                [
                    Some([true, false, false, false, false]),
                    Some([true, true, false, true, true]),
                    None
                ]
            );
            // 5 带时省一行只省 5 位，两行才写掩码；1 带时省全部五行也只省 5 位。
            assert_eq!(
                mask("sparse-5"),
                [None, Some([true, true, true, false, false])]
            );
            assert_eq!(mask("sparse-1"), [None, None]);
            assert_eq!(mask("dense-23"), [None, None]);
            assert_eq!(mask("absent-7"), [None, None, Some([false; 5])]);
        }

        /// 缺席标志的个数、所写带数之外的项和缺席对象的参数在写入任何位之前核对。
        #[test]
        fn dry_matrices_are_checked_before_anything_is_written() {
            let bands = AjocBands::new(7).expect("表 78 的带数");
            let rows = formula_rows(2, 7, &[]);
            let mut extra = rows.clone();
            *extra
                .get_mut(1)
                .and_then(|row| row.get_mut(3))
                .and_then(|values| values.get_mut(7))
                .expect("第 8 带") = 49;
            let check = |rows: &[AjocDryRow], absent: Option<&[bool]>, expected: Error| {
                let matrix = AjocDryMatrix {
                    rows,
                    bands,
                    sparse: true,
                    absent,
                    quantization: AjocQuantization::Fine,
                    second: None,
                    wet: None,
                    reduce_bands: false,
                };
                let mut w = BitWriter::new(1024).expect("上限合法");
                assert_eq!(write_ajoc(&mut w, matrix, 0, None), Err(expected));
                assert_eq!(w.bit_len(), 0);
                assert_eq!(matrix.dry_bits(None), Err(expected));
            };
            check(
                &rows,
                Some(&[false]),
                Error::AjocAbsentFlagsMismatch {
                    objects: 2,
                    flags: 1,
                },
            );
            check(
                &extra,
                None,
                Error::AjocUnusedBandNotZero {
                    point: 0,
                    object: 1,
                    channel: 3,
                    band: 7,
                },
            );
            check(
                &rows,
                Some(&[false, true]),
                Error::AjocAbsentObjectNotSilent {
                    point: 0,
                    object: 1,
                },
            );
            // 23 带时同一项在所写带内，照常写出。
            let matrix = AjocDryMatrix {
                bands: AjocBands::FULL,
                ..AjocDryMatrix::dense(&extra)
            };
            assert!(
                write_ajoc(
                    &mut BitWriter::new(1024).expect("上限合法"),
                    matrix,
                    0,
                    None
                )
                .is_ok()
            );
            // 依赖帧的前值须逐对象给出。
            let previous = vec![Some(rows.first().copied().expect("对象 0"))];
            let matrix = AjocDryMatrix {
                rows: &rows,
                bands,
                sparse: false,
                absent: None,
                quantization: AjocQuantization::Fine,
                second: None,
                wet: None,
                reduce_bands: false,
            };
            let mut w = BitWriter::new(1024).expect("上限合法");
            let mismatch = Error::AjocTimeReferenceMismatch {
                objects: 2,
                references: 1,
            };
            assert_eq!(
                write_ajoc(&mut w, matrix, 0, Some(dry_previous(&previous))),
                Err(mismatch)
            );
            assert_eq!(w.bit_len(), 0);
            assert_eq!(matrix.dry_bits(Some(&previous)), Err(mismatch));
        }

        /// 原型的前值：与公式行逐带相差 −1、0、+1（near）或 50（far），所写带数之外为 50。
        fn shifted_row(o: usize, bands: usize, far: bool) -> AjocDryRow {
            quantized_shifted_row(AjocQuantization::Fine, o, bands, far)
        }

        /// 同 [`shifted_row`]，在 `quantization` 的码值上偏移：near 逐带偏 −1、0、+1，far 偏 (nquant − 1) / 2，都对
        /// nquant 取模，再以细量化索引表示。
        fn quantized_shifted_row(
            quantization: AjocQuantization,
            o: usize,
            bands: usize,
            far: bool,
        ) -> AjocDryRow {
            let (levels, scale) = levels_and_scale(quantization);
            let rows = quantized_rows(quantization, o.checked_add(1).expect("小值"), bands, &[]);
            let mut row = *rows.last().expect("对象 o");
            for (c, values) in row.iter_mut().enumerate() {
                for (b, value) in values.iter_mut().take(bands).enumerate() {
                    let top = levels.checked_sub(1).expect("nquant 不为 0");
                    let shift = if far {
                        top / 2
                    } else {
                        // (v + (o + c + b) mod 3 − 1) mod nquant
                        o.checked_add(c)
                            .and_then(|sum| sum.checked_add(b))
                            .map(|sum| sum % 3)
                            .and_then(|step| step.checked_add(top))
                            .expect("小值")
                    };
                    *value = usize::from(*value)
                        .checked_div(scale)
                        .and_then(|code| code.checked_add(shift))
                        .and_then(|code| code.checked_rem(levels))
                        .and_then(|code| code.checked_mul(scale))
                        .and_then(|index| u8::try_from(index).ok())
                        .expect("不超过 100");
                }
            }
            row
        }

        /// 依赖帧原型的一个用例：标签、dry 索引、参数带数、是否允许稀疏矩阵、缺席标志和解码端前值。
        type DependentCase = (
            &'static str,
            Vec<AjocDryRow>,
            usize,
            bool,
            Vec<bool>,
            Vec<Option<AjocDryRow>>,
        );

        /// `tools/check_ajoc_huffman.py` 的五个依赖帧用例（ADR-0012 M7-2）。
        fn dependent_cases() -> Vec<DependentCase> {
            let all: &[usize] = &[0, 1, 2, 3, 4];
            let midpoint = |row: &mut AjocDryRow, channel: usize| {
                *row.get_mut(channel).expect("五路") = [50; AJOC_PARAMETER_BANDS];
            };
            let mut sparse_object_0 = shifted_row(0, 7, false);
            for channel in 1..5 {
                midpoint(&mut sparse_object_0, channel);
            }
            let mut sparse_object_1 = shifted_row(1, 7, false);
            *sparse_object_1.get_mut(2).expect("第 2 路") =
                *shifted_row(1, 7, true).get(2).expect("第 2 路");
            midpoint(&mut sparse_object_1, 3);
            let exact = *formula_rows(1, 1, &[]).first().expect("对象 0");
            vec![
                (
                    "dt-23",
                    formula_rows(2, 23, &[]),
                    23,
                    false,
                    vec![false; 2],
                    vec![
                        Some(shifted_row(0, 23, false)),
                        Some(shifted_row(1, 23, true)),
                    ],
                ),
                (
                    "dt-sparse-7",
                    formula_rows(3, 7, &[(0, &[1, 2, 3, 4]), (1, &[2])]),
                    7,
                    true,
                    vec![false; 3],
                    vec![Some(sparse_object_0), Some(sparse_object_1), None],
                ),
                (
                    "dt-absent-5",
                    formula_rows(3, 5, &[(1, all)]),
                    5,
                    true,
                    vec![false, true, false],
                    vec![
                        Some(shifted_row(0, 5, false)),
                        Some(shifted_row(1, 5, false)),
                        Some(shifted_row(2, 5, true)),
                    ],
                ),
                (
                    "dt-1",
                    formula_rows(2, 1, &[]),
                    1,
                    false,
                    vec![false; 2],
                    vec![Some(exact), Some(shifted_row(1, 1, false))],
                ),
                (
                    "dt-sparse-1",
                    formula_rows(3, 1, &[(0, &[1, 2, 3, 4]), (1, &[2, 3]), (2, &[2, 3, 4])]),
                    1,
                    true,
                    vec![false; 3],
                    vec![Some(exact), None, None],
                ),
            ]
        }

        /// 依赖帧的 `ajoc()` 与测试外原型 `tools/check_ajoc_huffman.py` 逐位相同（ADR-0012 第 4、7 条）：
        /// `ajoc_b_nodt = 0`，每个写出的行带 `diff_type`；上一帧缺席的对象只用频率差分。按前值独立读回后，各行与输入
        /// 相同，dry 位数与编码记录的口径一致。不给前值读，在首个时间差分行报缺少前值。
        #[test]
        fn dependent_ajoc_syntax_matches_the_independent_prototype() {
            const BITS: [(&str, usize); 5] = [
                ("dt-23", 1250),
                ("dt-sparse-7", 490),
                ("dt-absent-5", 310),
                ("dt-1", 55),
                ("dt-sparse-1", 108),
            ];
            const SHA256: &str = "35f1893845de486fb910dc2f12f36f2823eb7c3363cef0696e96dd4cb6f2b80a";

            let mut hasher = Sha256::new();
            let mut time_rows = Vec::new();
            for ((label, rows, bands, sparse, absent, previous), (expected, bit_len)) in
                dependent_cases().into_iter().zip(BITS)
            {
                assert_eq!(label, expected);
                let matrix = AjocDryMatrix {
                    rows: &rows,
                    bands: AjocBands::new(bands).expect("表 78 的带数"),
                    sparse,
                    absent: Some(&absent),
                    quantization: AjocQuantization::Fine,
                    second: None,
                    wet: None,
                    reduce_bands: false,
                };
                let mut w = BitWriter::new(1024).expect("上限合法");
                write_ajoc(&mut w, matrix, 0, Some(dry_previous(&previous))).expect("可写");
                let bits = w.bit_string();
                assert_eq!(bits.len(), bit_len, "{label}");
                hasher.update(format!("{label}:{bits}\n"));
                w.byte_align();
                let bytes = w.finish().expect("已对齐");
                let read = read_linked_ajoc(&mut Reader::new(&bytes), rows.len(), Some(&previous))
                    .expect("前值齐全");
                assert!(!read.no_time_differential, "{label}");
                assert_eq!(read.rows, rows, "{label}");
                assert_eq!(
                    read.dry_bits,
                    matrix.dry_bits(Some(&previous)).expect("可计"),
                    "{label}"
                );
                // 核对控制字段。单带边界用例在依赖帧中会额外写掩码。
                let present = read.present.iter().filter(|&&flag| flag).count();
                let sparse = read.masks.iter().flatten().count();
                let control_bits = 17_usize
                    .saturating_add(rows.len())
                    .saturating_add(present.saturating_add(sparse).saturating_mul(5));
                assert_eq!(
                    bits.len().checked_sub(read.dry_bits),
                    Some(control_bits),
                    "{label}"
                );
                let cold = read_linked_ajoc(&mut Reader::new(&bytes), rows.len(), None);
                if read.time_rows > 0 {
                    assert!(cold.is_err(), "{label}");
                } else {
                    assert_eq!(cold.map(|cold| cold.rows), Ok(rows.clone()), "{label}");
                }
                time_rows.push((label, read.time_rows));
            }
            assert_eq!(format!("{:x}", hasher.finalize()), SHA256);
            // near 前值使时间差分更短，far 前值和上一帧缺席的对象只用频率差分。
            assert!(time_rows.iter().all(|&(_, rows)| rows > 0), "{time_rows:?}");
        }

        /// 粗量化原型的一个用例：标签、以细量化索引表示的 dry 行、参数带数、是否允许稀疏矩阵、缺席标志，以及依赖帧解码端
        /// 的前值，`None` 为 I 帧。
        type CoarseCase = (
            &'static str,
            Vec<AjocDryRow>,
            usize,
            bool,
            Vec<bool>,
            Option<Vec<Option<AjocDryRow>>>,
        );

        /// `tools/check_ajoc_huffman.py` 的七个粗量化用例（ADR-0013 M8-1）：码值按 51 级构造，以细量化索引 2q 给出。
        fn coarse_cases() -> Vec<CoarseCase> {
            let coarse = AjocQuantization::Coarse;
            let rows = |objects: usize, bands: usize, zero_rows: &[(usize, &[usize])]| {
                quantized_rows(coarse, objects, bands, zero_rows)
            };
            let near = |o: usize, bands: usize| quantized_shifted_row(coarse, o, bands, false);
            let far = |o: usize, bands: usize| quantized_shifted_row(coarse, o, bands, true);
            let all: &[usize] = &[0, 1, 2, 3, 4];
            let midpoint = [FINE_DRY_ZERO; AJOC_PARAMETER_BANDS];
            // 上一帧对象 0 只传第 0 路；对象 1 的第 2 路远离本帧，第 3 路为省略的零行。
            let mut sparse_object_0 = near(0, 7);
            for values in sparse_object_0.iter_mut().skip(1) {
                *values = midpoint;
            }
            let mut sparse_object_1 = near(1, 7);
            *sparse_object_1.get_mut(2).expect("第 2 路") = *far(1, 7).get(2).expect("第 2 路");
            *sparse_object_1.get_mut(3).expect("第 3 路") = midpoint;
            vec![
                (
                    "coarse-23",
                    rows(2, 23, &[]),
                    23,
                    false,
                    vec![false; 2],
                    None,
                ),
                ("coarse-7", rows(2, 7, &[]), 7, false, vec![false; 2], None),
                ("coarse-1", rows(2, 1, &[]), 1, false, vec![false; 2], None),
                (
                    "coarse-sparse-23",
                    rows(3, 23, &[(0, &[1, 2, 3, 4]), (1, &[2])]),
                    23,
                    true,
                    vec![false; 3],
                    None,
                ),
                (
                    "coarse-absent-5",
                    rows(3, 5, &[(1, all)]),
                    5,
                    true,
                    vec![false, true, false],
                    None,
                ),
                (
                    "coarse-dt-23",
                    rows(2, 23, &[]),
                    23,
                    false,
                    vec![false; 2],
                    Some(vec![Some(near(0, 23)), Some(far(1, 23))]),
                ),
                (
                    "coarse-dt-sparse-7",
                    rows(3, 7, &[(0, &[1, 2, 3, 4]), (1, &[2])]),
                    7,
                    true,
                    vec![false; 3],
                    Some(vec![Some(sparse_object_0), Some(sparse_object_1), None]),
                ),
            ]
        }

        /// 七个粗量化用例的 `ajoc()` 与测试外原型 `tools/check_ajoc_huffman.py` 逐位相同（ADR-0013 第 2、6 条）：
        /// 存在对象写 `ajoc_quant_select = 1`，码值是细量化索引的一半，零行按中点 25 计。独立读回后各行与输入相同，
        /// dry 位数与编码记录的口径一致，控制字段与细量化相同。同一组级按细量化写出的位串也与原型逐位相同，读回的索引
        /// 和稀疏掩码相同，即解码端的反量化矩阵相同。
        #[test]
        fn coarse_ajoc_syntax_matches_the_independent_prototype() {
            const BITS: [(&str, usize, usize); 7] = [
                ("coarse-23", 2348, 2780),
                ("coarse-7", 748, 881),
                ("coarse-1", 148, 170),
                ("coarse-sparse-23", 2376, 2806),
                ("coarse-absent-5", 547, 642),
                ("coarse-dt-23", 1429, 1758),
                ("coarse-dt-sparse-7", 546, 651),
            ];
            const SHA256: &str = "1fa8b076b279f11587a885d2e65f160931b2617cd11abdc70311ba019c704773";
            const AS_FINE_SHA256: &str =
                "95103e374f7e280f0df35fa6e906c073264da98c6c6152c94965e221a9a38392";

            fn write(
                matrix: AjocDryMatrix<'_>,
                previous: Option<&[Option<AjocDryRow>]>,
            ) -> (String, ReadAjoc) {
                let mut w = BitWriter::new(1024).expect("上限合法");
                write_ajoc(&mut w, matrix, 0, previous.map(dry_previous)).expect("可写");
                let bits = w.bit_string();
                w.byte_align();
                let read = read_linked_ajoc(
                    &mut Reader::new(&w.finish().expect("已对齐")),
                    matrix.rows.len(),
                    previous,
                )
                .expect("前值齐全");
                (bits, read)
            }
            let mut hasher = Sha256::new();
            let mut as_fine = Sha256::new();
            for ((label, rows, bands, sparse, absent, previous), (expected, bit_len, fine_len)) in
                coarse_cases().into_iter().zip(BITS)
            {
                assert_eq!(label, expected);
                let previous = previous.as_deref();
                let matrix = AjocDryMatrix {
                    rows: &rows,
                    bands: AjocBands::new(bands).expect("表 78 的带数"),
                    sparse,
                    absent: Some(&absent),
                    quantization: AjocQuantization::Coarse,
                    second: None,
                    wet: None,
                    reduce_bands: false,
                };
                let (bits, read) = write(matrix, previous);
                assert_eq!(bits.len(), bit_len, "{label}");
                hasher.update(format!("{label}:{bits}\n"));
                assert_eq!(read.no_time_differential, previous.is_none(), "{label}");
                assert_eq!(read.rows, rows, "{label}");
                let present: Vec<_> = absent.iter().map(|absent| !absent).collect();
                assert_eq!(read.present, present, "{label}");
                let quantizations: Vec<_> = present
                    .iter()
                    .map(|&present| present.then_some(AjocQuantization::Coarse))
                    .collect();
                assert_eq!(read.quantizations, quantizations, "{label}");
                assert_eq!(
                    read.dry_bits,
                    matrix.dry_bits(previous).expect("可计"),
                    "{label}"
                );
                // 17 位固定字段、每对象一个存在标志，每个存在对象 5 位配置，稀疏对象另有 5 位掩码。
                let present_objects = present.iter().filter(|&&present| present).count();
                let sparse_objects = read.masks.iter().flatten().count();
                let control_bits = 17_usize.saturating_add(rows.len()).saturating_add(
                    present_objects
                        .saturating_add(sparse_objects)
                        .saturating_mul(5),
                );
                assert_eq!(
                    bits.len().checked_sub(read.dry_bits),
                    Some(control_bits),
                    "{label}"
                );
                assert_eq!(read.time_rows > 0, previous.is_some(), "{label}");

                let fine = AjocDryMatrix {
                    quantization: AjocQuantization::Fine,
                    ..matrix
                };
                let (fine_bits, fine_read) = write(fine, previous);
                assert_eq!(fine_bits.len(), fine_len, "{label}");
                as_fine.update(format!("{label}:{fine_bits}\n"));
                assert_eq!(fine_read.rows, read.rows, "{label}");
                assert_eq!(fine_read.masks, read.masks, "{label}");
                assert_eq!(
                    fine_read.quantizations,
                    present
                        .iter()
                        .map(|&present| present.then_some(AjocQuantization::Fine))
                        .collect::<Vec<_>>(),
                    "{label}"
                );
            }
            assert_eq!(format!("{:x}", hasher.finalize()), SHA256);
            assert_eq!(format!("{:x}", as_fine.finalize()), AS_FINE_SHA256);
        }

        /// 粗量化只能表示偶数的细量化索引：所写带内出现奇数索引时，写帧与位数统计都报出首个这样的位置，不写任何位；
        /// 所写带之外的项仍按 50 核对（ADR-0013 第 2 条）。
        #[test]
        fn coarse_quantization_rejects_odd_indices() {
            let mut rows = quantized_rows(AjocQuantization::Coarse, 2, 7, &[]);
            let target = rows
                .get_mut(1)
                .and_then(|row| row.get_mut(3))
                .and_then(|values| values.get_mut(4))
                .expect("对象 1 第 3 路第 4 带");
            *target = target.checked_add(1).expect("偶数小于 100");
            let odd = *target;
            let matrix = AjocDryMatrix {
                rows: &rows,
                bands: AjocBands::new(7).expect("表 78 的带数"),
                sparse: false,
                absent: None,
                quantization: AjocQuantization::Coarse,
                second: None,
                wet: None,
                reduce_bands: false,
            };
            let error = Error::AjocIndexNotCoarse {
                point: 0,
                object: 1,
                channel: 3,
                band: 4,
                index: odd,
            };
            let mut w = BitWriter::new(1024).expect("上限合法");
            assert_eq!(write_ajoc(&mut w, matrix, 0, None), Err(error));
            assert_eq!(w.bit_len(), 0);
            assert_eq!(matrix.dry_bits(None), Err(error));
            // 细量化可以表示同一行。
            let fine = AjocDryMatrix {
                quantization: AjocQuantization::Fine,
                ..matrix
            };
            assert!(fine.dry_bits(None).is_ok());
            // 带外项先按 AjocUnusedBandNotZero 报出。
            let mut outside = quantized_rows(AjocQuantization::Coarse, 1, 7, &[]);
            *outside
                .first_mut()
                .and_then(|row| row.first_mut())
                .and_then(|values| values.get_mut(7))
                .expect("第 7 带") = 51;
            let matrix = AjocDryMatrix {
                rows: &outside,
                ..matrix
            };
            assert_eq!(
                matrix.dry_bits(None),
                Err(Error::AjocUnusedBandNotZero {
                    point: 0,
                    object: 0,
                    channel: 0,
                    band: 7
                })
            );
        }

        /// 粗量化依赖帧的前值若有奇数索引，就不是上一帧的粗量化码值，该行改写频率差分；其余行照常比较码长
        /// （ADR-0013 第 2 条）。
        #[test]
        fn coarse_time_reference_with_odd_index_falls_back_to_frequency() {
            let rows = quantized_rows(AjocQuantization::Coarse, 2, 23, &[]);
            let near = |o| quantized_shifted_row(AjocQuantization::Coarse, o, 23, false);
            let previous = vec![Some(near(0)), Some(near(1))];
            let matrix = AjocDryMatrix {
                rows: &rows,
                bands: AjocBands::FULL,
                sparse: false,
                absent: None,
                quantization: AjocQuantization::Coarse,
                second: None,
                wet: None,
                reduce_bands: false,
            };
            let read = |previous: &[Option<AjocDryRow>]| {
                let mut w = BitWriter::new(1024).expect("上限合法");
                write_ajoc(&mut w, matrix, 0, Some(dry_previous(previous))).expect("可写");
                w.byte_align();
                let bytes = w.finish().expect("已对齐");
                read_linked_ajoc(&mut Reader::new(&bytes), rows.len(), Some(previous))
                    .expect("前值齐全")
            };
            let even = read(&previous);
            let mut odd_previous = previous.clone();
            let value = odd_previous
                .get_mut(1)
                .and_then(Option::as_mut)
                .and_then(|row| row.get_mut(2))
                .and_then(|values| values.get_mut(9))
                .expect("对象 1 第 2 路第 9 带");
            *value = value.checked_add(1).expect("偶数小于 100");
            let odd = read(&odd_previous);
            assert_eq!(odd.time_rows.checked_add(1), Some(even.time_rows));
            assert_eq!(
                (odd.rows.as_slice(), even.rows.as_slice()),
                (&*rows, &*rows)
            );
            assert_eq!(
                odd.dry_bits,
                matrix.dry_bits(Some(&odd_previous)).expect("可计")
            );
            assert!(odd.dry_bits > even.dry_bits);
        }

        /// 两数据点原型的一个用例（ADR-0014 M8-2）。`previous` 为依赖帧解码端的前值，`None` 为 I 帧。
        struct TwoPointCase {
            label: &'static str,
            rows: Vec<AjocDryRow>,
            start: u8,
            second: Vec<AjocDryRow>,
            bands: usize,
            sparse: bool,
            absent: Vec<bool>,
            quantization: AjocQuantization,
            previous: Option<Vec<Option<AjocDryRow>>>,
        }

        /// 把 `row` 的 `channels` 各路换成中点 50。
        fn with_zero_channels(mut row: AjocDryRow, channels: &[usize]) -> AjocDryRow {
            for &channel in channels {
                *row.get_mut(channel).expect("五路") = [FINE_DRY_ZERO; AJOC_PARAMETER_BANDS];
            }
            row
        }

        /// `tools/check_ajoc_huffman.py` 的九个两数据点用例：第二个数据点由 near、far 和零行组成。对象 0 的第 1 路只在
        /// 第二个数据点非零，对象 1 的第 4 路只在第二个数据点为零，两者都不能省略。
        fn two_point_cases() -> Vec<TwoPointCase> {
            let all: &[usize] = &[0, 1, 2, 3, 4];
            let near = |o: usize, bands: usize| shifted_row(o, bands, false);
            let far = |o: usize, bands: usize| shifted_row(o, bands, true);
            let sparse_rows = || formula_rows(3, 7, &[(0, &[1, 2, 3, 4]), (1, &[2])]);
            let second_sparse = vec![
                with_zero_channels(near(0, 7), &[2, 3, 4]),
                with_zero_channels(near(1, 7), &[2, 3]),
                near(2, 7),
            ];
            let mut previous_object_1 = with_zero_channels(near(1, 7), &[3]);
            *previous_object_1.get_mut(2).expect("第 2 路") = *far(1, 7).get(2).expect("第 2 路");
            let exact = *formula_rows(1, 1, &[]).first().expect("对象 0");
            let same = formula_rows(2, 7, &[]);
            let coarse = AjocQuantization::Coarse;
            let coarse_shifted = |o: usize, far: bool| quantized_shifted_row(coarse, o, 7, far);
            let case = |label, rows, second, bands| TwoPointCase {
                label,
                rows,
                start: 16,
                second,
                bands,
                sparse: false,
                absent: vec![false; 2],
                quantization: AjocQuantization::Fine,
                previous: None,
            };
            vec![
                case(
                    "two-23",
                    formula_rows(2, 23, &[]),
                    vec![near(0, 23), near(1, 23)],
                    23,
                ),
                TwoPointCase {
                    sparse: true,
                    absent: vec![false; 3],
                    ..case("two-sparse-7", sparse_rows(), second_sparse.clone(), 7)
                },
                TwoPointCase {
                    sparse: true,
                    absent: vec![false, true, false],
                    ..case(
                        "two-absent-5",
                        formula_rows(3, 5, &[(1, all)]),
                        vec![
                            near(0, 5),
                            [[FINE_DRY_ZERO; AJOC_PARAMETER_BANDS]; AJOC_CORE_CHANNELS],
                            far(2, 5),
                        ],
                        5,
                    )
                },
                TwoPointCase {
                    previous: Some(vec![Some(near(0, 23)), Some(far(1, 23))]),
                    ..case(
                        "two-dt-23",
                        formula_rows(2, 23, &[]),
                        vec![near(0, 23), near(1, 23)],
                        23,
                    )
                },
                TwoPointCase {
                    sparse: true,
                    absent: vec![false; 3],
                    previous: Some(vec![
                        Some(with_zero_channels(near(0, 7), &[1, 2, 3, 4])),
                        Some(previous_object_1),
                        None,
                    ]),
                    ..case("two-dt-sparse-7", sparse_rows(), second_sparse, 7)
                },
                TwoPointCase {
                    previous: Some(same.iter().copied().map(Some).collect()),
                    ..case("two-same-dt-7", same.clone(), same.clone(), 7)
                },
                TwoPointCase {
                    quantization: coarse,
                    previous: Some(vec![
                        Some(coarse_shifted(0, false)),
                        Some(coarse_shifted(1, true)),
                    ]),
                    ..case(
                        "two-coarse-dt-7",
                        quantized_rows(coarse, 2, 7, &[]),
                        vec![coarse_shifted(0, false), coarse_shifted(1, false)],
                        7,
                    )
                },
                TwoPointCase {
                    start: 31,
                    previous: Some(vec![Some(exact), Some(near(1, 1))]),
                    ..case(
                        "two-dt-1-at-31",
                        formula_rows(2, 1, &[]),
                        vec![near(0, 1), near(1, 1)],
                        1,
                    )
                },
                // 单带零行在 I 帧的第一个数据点占 1 位、第二个数据点占 2 位：对象 0 的两个零行共省 6 位，多于 5 个
                // 存在标志，只算第一个数据点则只省 2 位。
                TwoPointCase {
                    sparse: true,
                    ..case(
                        "two-sparse-1",
                        formula_rows(2, 1, &[(0, &[3, 4]), (1, &[4])]),
                        formula_rows(2, 1, &[(0, &[3, 4]), (1, &[4])]),
                        1,
                    )
                },
            ]
        }

        /// 九个两数据点用例的 `ajoc()` 与测试外原型 `tools/check_ajoc_huffman.py` 逐位相同（ADR-0014 第 2、3、7 条）：
        /// `ajoc_num_dpoints = 2`，各对象的配置只写一次，数据按对象、数据点、核心声道排列。独立读回后两个数据点的各行、
        /// 起始时隙与输入相同，dry 位数与编码记录的口径一致。I 帧的第二个数据点只用频率差分；依赖帧的第二个数据点以
        /// 本帧第一个数据点为前值，所以第一个数据点不用时间差分时，不给上一帧前值也能完整读回。
        #[test]
        fn two_point_ajoc_syntax_matches_the_independent_prototype() {
            const BITS: [(&str, usize); 9] = [
                ("two-23", 3775),
                ("two-sparse-7", 1270),
                ("two-absent-5", 976),
                ("two-dt-23", 1832),
                ("two-dt-sparse-7", 759),
                ("two-same-dt-7", 200),
                ("two-coarse-dt-7", 629),
                ("two-dt-1-at-31", 96),
                ("two-sparse-1", 253),
            ];
            const SHA256: &str = "22804ebba5af466bedd1c8c8157108a834be097e496120f116407a9956910938";

            let mut hasher = Sha256::new();
            for (case, (expected, bit_len)) in two_point_cases().into_iter().zip(BITS) {
                let label = case.label;
                assert_eq!(label, expected);
                let previous = case.previous.as_deref();
                let matrix = AjocDryMatrix {
                    rows: &case.rows,
                    bands: AjocBands::new(case.bands).expect("表 78 的带数"),
                    sparse: case.sparse,
                    absent: Some(&case.absent),
                    quantization: case.quantization,
                    second: Some(AjocSecondPoint {
                        start: case.start,
                        rows: &case.second,
                    }),
                    wet: None,
                    reduce_bands: false,
                };
                let mut w = BitWriter::new(1024).expect("上限合法");
                write_ajoc(&mut w, matrix, 0, previous.map(dry_previous)).expect("可写");
                let bits = w.bit_string();
                assert_eq!(bits.len(), bit_len, "{label}");
                hasher.update(format!("{label}:{bits}\n"));
                w.byte_align();
                let bytes = w.finish().expect("已对齐");
                let objects = case.rows.len();
                let read = read_linked_ajoc(&mut Reader::new(&bytes), objects, previous)
                    .expect("前值齐全");
                assert_eq!(read.no_time_differential, previous.is_none(), "{label}");
                assert_eq!(read.rows, case.rows, "{label}");
                let second = read.second.as_ref().expect("两个数据点");
                assert_eq!(
                    (second.start, &second.rows),
                    (case.start, &case.second),
                    "{label}"
                );
                assert_eq!(read.last_rows(), case.second.as_slice(), "{label}");
                let present: Vec<_> = case.absent.iter().map(|absent| !absent).collect();
                assert_eq!(read.present, present, "{label}");
                assert_eq!(
                    read.dry_bits,
                    matrix.dry_bits(previous).expect("可计"),
                    "{label}"
                );
                // 28 位固定字段（含两组起始时隙与斜坡长度）、每对象一个存在标志，每个存在对象 5 位配置，稀疏对象另有
                // 5 位掩码。
                let present_objects = present.iter().filter(|&&present| present).count();
                let sparse_objects = read.masks.iter().flatten().count();
                let control_bits = 28_usize.saturating_add(objects).saturating_add(
                    present_objects
                        .saturating_add(sparse_objects)
                        .saturating_mul(5),
                );
                assert_eq!(
                    bits.len().checked_sub(read.dry_bits),
                    Some(control_bits),
                    "{label}"
                );
                if label == "two-sparse-1" {
                    assert_eq!(
                        read.masks,
                        [Some([true, true, true, false, false]), None],
                        "只有两个数据点合计才值得写掩码"
                    );
                }
                // 第二个数据点在依赖帧都对第一个数据点取了时间差分，I 帧都没有。
                assert_eq!(second.time_rows > 0, previous.is_some(), "{label}");
                let first_time_rows = read.time_rows.checked_sub(second.time_rows);
                let cold = read_linked_ajoc(&mut Reader::new(&bytes), objects, None);
                if first_time_rows > Some(0) {
                    assert!(cold.is_err(), "{label}");
                } else {
                    assert_eq!(cold, Ok(read.clone()), "{label}");
                }
            }
            assert_eq!(format!("{:x}", hasher.finalize()), SHA256);
        }

        /// wet 行原型的一个用例（ADR-0015 M8-3）。`wet` 依次为各数据点的 wet 行，`wet_previous` 为依赖帧解码端的
        /// wet 前值，`None` 表示没有 wet 前值。
        struct WetCase {
            label: &'static str,
            two: TwoPointCase,
            decorrelators: u8,
            wet: Vec<Vec<AjocWetRow>>,
            wet_previous: Option<Vec<Option<AjocWetRow>>>,
        }

        /// wet 量化方式的等级数 nquant 与码值换成细量化索引的倍数：表 31 第 q 级即表 32 第 2q 级。
        fn wet_levels_and_scale(quantization: AjocQuantization) -> (usize, usize) {
            match quantization {
                AjocQuantization::Coarse => (21, 2),
                AjocQuantization::Fine => (41, 1),
            }
        }

        /// 与 tools/check_ajoc_huffman.py 相同的 wet 行：对象 o、去相关器 d、参数带 b 取 (11o + 17d + 3b + 2) mod nquant，
        /// 以细量化索引表示。`zero_rows` 列出的行、`decorrelators` 之外的行和所写带数之外的项取 20。
        fn wet_formula_rows(
            quantization: AjocQuantization,
            objects: usize,
            bands: usize,
            decorrelators: usize,
            zero_rows: &[(usize, &[usize])],
        ) -> Vec<AjocWetRow> {
            let (levels, scale) = wet_levels_and_scale(quantization);
            (0..objects)
                .map(|o| {
                    core::array::from_fn(|d| {
                        let zero = d >= decorrelators
                            || zero_rows
                                .iter()
                                .any(|&(object, rows)| object == o && rows.contains(&d));
                        core::array::from_fn(|b| {
                            if zero || b >= bands {
                                return FINE_WET_ZERO;
                            }
                            [(11, o), (17, d), (3, b)]
                                .into_iter()
                                .try_fold(2_usize, |sum, (k, v)| sum.checked_add(v.checked_mul(k)?))
                                .and_then(|sum| sum.checked_rem(levels))
                                .and_then(|code| code.checked_mul(scale))
                                .and_then(|index| u8::try_from(index).ok())
                                .expect("不超过 40")
                        })
                    })
                })
                .collect()
        }

        /// 对象 o 的 wet 行在码值上偏移：near 逐带偏 −1、0、+1，far 偏 (nquant − 1) / 2，都对 nquant 取模。
        fn wet_shifted_row(
            quantization: AjocQuantization,
            o: usize,
            bands: usize,
            decorrelators: usize,
            far: bool,
        ) -> AjocWetRow {
            let (levels, scale) = wet_levels_and_scale(quantization);
            let rows = wet_formula_rows(
                quantization,
                o.checked_add(1).expect("小值"),
                bands,
                decorrelators,
                &[],
            );
            let mut row = *rows.last().expect("对象 o");
            let top = levels.checked_sub(1).expect("nquant 不为 0");
            for (d, values) in row.iter_mut().enumerate().take(decorrelators) {
                for (b, value) in values.iter_mut().take(bands).enumerate() {
                    let shift = if far {
                        top / 2
                    } else {
                        // (v + (o + d + b) mod 3 − 1) mod nquant
                        o.checked_add(d)
                            .and_then(|sum| sum.checked_add(b))
                            .map(|sum| sum % 3)
                            .and_then(|step| step.checked_add(top))
                            .expect("小值")
                    };
                    *value = usize::from(*value)
                        .checked_div(scale)
                        .and_then(|code| code.checked_add(shift))
                        .and_then(|code| code.checked_rem(levels))
                        .and_then(|code| code.checked_mul(scale))
                        .and_then(|index| u8::try_from(index).ok())
                        .expect("不超过 40");
                }
            }
            row
        }

        /// 把 `row` 的 `decorrelators` 各行换成零点 20。
        fn with_zero_decorrelators(mut row: AjocWetRow, decorrelators: &[usize]) -> AjocWetRow {
            for &decorrelator in decorrelators {
                *row.get_mut(decorrelator).expect("至多七行") =
                    [FINE_WET_ZERO; AJOC_PARAMETER_BANDS];
            }
            row
        }

        /// `tools/check_ajoc_huffman.py` 的十四个 wet 用例。dry 行与前值沿用两数据点用例的构造。
        fn wet_cases() -> Vec<WetCase> {
            let fine = AjocQuantization::Fine;
            let coarse = AjocQuantization::Coarse;
            let all: &[usize] = &[0, 1, 2, 3, 4];
            let near = |o: usize, bands: usize| shifted_row(o, bands, false);
            let far = |o: usize, bands: usize| shifted_row(o, bands, true);
            let wet_near = |q, o, bands, k| wet_shifted_row(q, o, bands, k, false);
            let wet_far = |q, o, bands, k| wet_shifted_row(q, o, bands, k, true);
            let sparse_rows = || formula_rows(3, 7, &[(0, &[1, 2, 3, 4]), (1, &[2])]);
            let sparse_wet = || wet_formula_rows(fine, 3, 7, 3, &[(0, &[1, 2]), (1, &[0])]);
            let mut previous_object_1 = with_zero_channels(near(1, 7), &[3]);
            *previous_object_1.get_mut(2).expect("第 2 路") = *far(1, 7).get(2).expect("第 2 路");
            let sparse_previous = vec![
                Some(with_zero_channels(near(0, 7), &[1, 2, 3, 4])),
                Some(previous_object_1),
                None,
            ];
            let mut wet_previous_object_1 = wet_near(fine, 1, 7, 3);
            *wet_previous_object_1.first_mut().expect("第 0 行") =
                *wet_far(fine, 1, 7, 3).first().expect("第 0 行");
            let sparse_wet_previous = vec![
                Some(with_zero_decorrelators(wet_near(fine, 0, 7, 3), &[1, 2])),
                Some(wet_previous_object_1),
                None,
            ];
            let second_sparse = vec![
                with_zero_channels(near(0, 7), &[2, 3, 4]),
                with_zero_channels(near(1, 7), &[2, 3]),
                near(2, 7),
            ];
            let mut second_wet_object_1 = with_zero_decorrelators(wet_near(fine, 1, 7, 3), &[0]);
            *second_wet_object_1.get_mut(2).expect("第 2 行") =
                *wet_far(fine, 1, 7, 3).get(2).expect("第 2 行");
            let second_sparse_wet = vec![
                with_zero_decorrelators(wet_near(fine, 0, 7, 3), &[2]),
                second_wet_object_1,
                wet_near(fine, 2, 7, 3),
            ];
            let coarse_shifted = |o: usize, far: bool| quantized_shifted_row(coarse, o, 7, far);
            // 对象 0 只有一路 dry 零行，两行 wet 零行使节省多于 5 + 3 个存在标志；对象 1 的两路 dry 零行不够。
            let sparse_3 = vec![
                with_zero_channels(*formula_rows(1, 3, &[]).first().expect("对象 0"), &[4]),
                with_zero_channels(*formula_rows(2, 3, &[]).last().expect("对象 1"), &[3, 4]),
            ];
            let case = |label, rows: Vec<AjocDryRow>, bands, decorrelators: u8, wet| WetCase {
                label,
                two: TwoPointCase {
                    label,
                    absent: vec![false; rows.len()],
                    rows,
                    start: 0,
                    second: Vec::new(),
                    bands,
                    sparse: false,
                    quantization: fine,
                    previous: None,
                },
                decorrelators,
                wet: vec![wet],
                wet_previous: None,
            };
            let with = |case: WetCase, change: &dyn Fn(&mut WetCase)| {
                let mut case = case;
                change(&mut case);
                case
            };
            vec![
                case(
                    "wet-1-23",
                    formula_rows(2, 23, &[]),
                    23,
                    1,
                    wet_formula_rows(fine, 2, 23, 1, &[]),
                ),
                case(
                    "wet-3-7",
                    formula_rows(3, 7, &[]),
                    7,
                    3,
                    wet_formula_rows(fine, 3, 7, 3, &[]),
                ),
                case(
                    "wet-7-5",
                    formula_rows(2, 5, &[]),
                    5,
                    7,
                    wet_formula_rows(fine, 2, 5, 7, &[]),
                ),
                case(
                    "wet-zero-1-15",
                    formula_rows(2, 15, &[]),
                    15,
                    1,
                    wet_formula_rows(fine, 2, 15, 1, &[(0, &[0]), (1, &[0])]),
                ),
                with(
                    case(
                        "wet-sparse-23",
                        formula_rows(3, 23, &[(0, &[1, 2, 3, 4]), (1, &[2])]),
                        23,
                        3,
                        wet_formula_rows(fine, 3, 23, 3, &[(0, &[1, 2]), (1, &[0])]),
                    ),
                    &|case| case.two.sparse = true,
                ),
                with(
                    case(
                        "wet-sparse-3",
                        sparse_3.clone(),
                        3,
                        3,
                        wet_formula_rows(fine, 2, 3, 3, &[(0, &[0, 2])]),
                    ),
                    &|case| case.two.sparse = true,
                ),
                with(
                    case(
                        "wet-absent-5",
                        formula_rows(3, 5, &[(1, all)]),
                        5,
                        2,
                        wet_formula_rows(fine, 3, 5, 2, &[(1, &[0, 1])]),
                    ),
                    &|case| {
                        case.two.sparse = true;
                        case.two.absent = vec![false, true, false];
                    },
                ),
                with(
                    case(
                        "wet-coarse-7",
                        quantized_rows(coarse, 2, 7, &[]),
                        7,
                        3,
                        wet_formula_rows(coarse, 2, 7, 3, &[]),
                    ),
                    &|case| case.two.quantization = coarse,
                ),
                with(
                    case(
                        "wet-dt-23",
                        formula_rows(2, 23, &[]),
                        23,
                        2,
                        wet_formula_rows(fine, 2, 23, 2, &[]),
                    ),
                    &|case| {
                        case.two.previous = Some(vec![Some(near(0, 23)), Some(far(1, 23))]);
                        case.wet_previous = Some(vec![
                            Some(wet_near(fine, 0, 23, 2)),
                            Some(wet_far(fine, 1, 23, 2)),
                        ]);
                    },
                ),
                with(
                    case("wet-dt-sparse-7", sparse_rows(), 7, 3, sparse_wet()),
                    &|case| {
                        case.two.sparse = true;
                        case.two.previous = Some(sparse_previous.clone());
                        case.wet_previous = Some(sparse_wet_previous.clone());
                    },
                ),
                with(
                    case(
                        "wet-dt-nowet-7",
                        formula_rows(2, 7, &[]),
                        7,
                        2,
                        wet_formula_rows(fine, 2, 7, 2, &[]),
                    ),
                    &|case| case.two.previous = Some(vec![Some(near(0, 7)), Some(far(1, 7))]),
                ),
                with(
                    case(
                        "wet-two-23",
                        formula_rows(2, 23, &[]),
                        23,
                        2,
                        wet_formula_rows(fine, 2, 23, 2, &[]),
                    ),
                    &|case| {
                        case.two.start = 16;
                        case.two.second = vec![near(0, 23), near(1, 23)];
                        case.wet
                            .push(vec![wet_near(fine, 0, 23, 2), wet_near(fine, 1, 23, 2)]);
                    },
                ),
                with(
                    case("wet-two-dt-sparse-7", sparse_rows(), 7, 3, sparse_wet()),
                    &|case| {
                        case.two.sparse = true;
                        case.two.previous = Some(sparse_previous.clone());
                        case.two.start = 16;
                        case.two.second = second_sparse.clone();
                        case.wet.push(second_sparse_wet.clone());
                        case.wet_previous = Some(sparse_wet_previous.clone());
                    },
                ),
                with(
                    case(
                        "wet-two-coarse-dt-7",
                        quantized_rows(coarse, 2, 7, &[]),
                        7,
                        3,
                        wet_formula_rows(coarse, 2, 7, 3, &[]),
                    ),
                    &|case| {
                        case.two.quantization = coarse;
                        case.two.previous = Some(vec![
                            Some(coarse_shifted(0, false)),
                            Some(coarse_shifted(1, true)),
                        ]);
                        case.two.start = 16;
                        case.two.second = vec![coarse_shifted(0, false), coarse_shifted(1, false)];
                        case.wet
                            .push(vec![wet_near(coarse, 0, 7, 3), wet_near(coarse, 1, 7, 3)]);
                        case.wet_previous = Some(vec![
                            Some(wet_near(coarse, 0, 7, 3)),
                            Some(wet_far(coarse, 1, 7, 3)),
                        ]);
                    },
                ),
            ]
        }

        /// 十四个 wet 用例的 `ajoc()` 与测试外原型 `tools/check_ajoc_huffman.py` 逐位相同（ADR-0015 第 2、3、7 条）：
        /// `ajoc_num_decorr` 与各去相关器的启用标志在对象存在标志之前，稀疏矩阵的对象在 dry 掩码后写 wet 掩码，每个
        /// 数据点先写 dry 再写 wet。独立读回后各数据点的 dry、wet 行与输入相同，dry、wet 位数与位数统计一致；第一个
        /// 数据点不用时间差分时，不给上一帧前值也能完整读回。
        #[test]
        fn wet_ajoc_syntax_matches_the_independent_prototype() {
            const BITS: [(&str, usize); 14] = [
                ("wet-1-23", 2178),
                ("wet-3-7", 1329),
                ("wet-7-5", 932),
                ("wet-zero-1-15", 1323),
                ("wet-sparse-23", 2675),
                ("wet-sparse-3", 342),
                ("wet-absent-5", 609),
                ("wet-coarse-7", 989),
                ("wet-dt-23", 1626),
                ("wet-dt-sparse-7", 668),
                ("wet-dt-nowet-7", 591),
                ("wet-two-23", 4778),
                ("wet-two-dt-sparse-7", 1130),
                ("wet-two-coarse-dt-7", 912),
            ];
            const SHA256: &str = "e46437deffb90f14308e6c4426a662a611995e52a52e45d55548d72bcb22a07a";

            let mut hasher = Sha256::new();
            for (case, (expected, bit_len)) in wet_cases().into_iter().zip(BITS) {
                let label = case.label;
                assert_eq!(label, expected);
                let two = &case.two;
                let decorrelators = usize::from(case.decorrelators);
                let wet_rows = case.wet.first().expect("第一个数据点");
                let wet_second = case.wet.get(1);
                let previous = two.previous.as_deref().map(|dry| AjocPrevious {
                    dry,
                    wet: case.wet_previous.as_deref(),
                    bands: None,
                });
                let matrix = AjocDryMatrix {
                    rows: &two.rows,
                    bands: AjocBands::new(two.bands).expect("表 78 的带数"),
                    sparse: two.sparse,
                    absent: Some(&two.absent),
                    quantization: two.quantization,
                    second: (!two.second.is_empty()).then_some(AjocSecondPoint {
                        start: two.start,
                        rows: &two.second,
                    }),
                    wet: Some(AjocWetMatrix {
                        decorrelators: case.decorrelators,
                        rows: wet_rows,
                        second: wet_second.map(Vec::as_slice),
                    }),
                    reduce_bands: false,
                };
                let mut w = BitWriter::new(2048).expect("上限合法");
                write_ajoc(&mut w, matrix, 0, previous).expect("可写");
                let bits = w.bit_string();
                assert_eq!(bits.len(), bit_len, "{label}");
                hasher.update(format!("{label}:{bits}\n"));
                w.byte_align();
                let bytes = w.finish().expect("已对齐");
                let objects = two.rows.len();
                let read_previous = previous.map(|previous| ReadPrevious {
                    dry: previous.dry,
                    wet: previous.wet,
                    bands: None,
                });
                let read = read_ajoc_parameters(&mut Reader::new(&bytes), objects, read_previous)
                    .expect("前值齐全");
                assert_eq!(read.no_time_differential, previous.is_none(), "{label}");
                assert_eq!(read.decorrelators, vec![true; decorrelators], "{label}");
                assert_eq!(
                    (&read.rows, &read.wet_rows),
                    (&two.rows, wet_rows),
                    "{label}"
                );
                match (&read.second, wet_second) {
                    (None, None) => assert!(two.second.is_empty(), "{label}"),
                    (Some(second), Some(wet)) => {
                        assert_eq!(
                            (second.start, &second.rows, &second.wet_rows),
                            (two.start, &two.second, wet),
                            "{label}"
                        );
                    }
                    _ => panic!("{label}: 数据点个数不符"),
                }
                assert_eq!(
                    read.last_wet_rows(),
                    case.wet.last().expect("至少一个数据点").as_slice(),
                    "{label}"
                );
                let present: Vec<_> = two.absent.iter().map(|absent| !absent).collect();
                assert_eq!(read.present, present, "{label}");
                assert_eq!(
                    matrix.parameter_bits(previous).expect("可计"),
                    AjocParameterBits {
                        dry: read.dry_bits,
                        wet: read.wet_bits,
                    },
                    "{label}"
                );
                // 固定字段：3 位去相关器个数、K 个启用标志、每对象一个存在标志、2 位数据点个数，每个数据点 11 位起始时隙
                // 与斜坡长度，1 位 ajoc_b_nodt；每个存在对象 5 位配置，稀疏对象另有 5 + K 位掩码。
                let points = case.wet.len();
                let present_objects = present.iter().filter(|&&present| present).count();
                let sparse_objects = read.masks.iter().flatten().count();
                assert_eq!(
                    read.wet_masks.iter().flatten().count(),
                    sparse_objects,
                    "{label}"
                );
                let control_bits = [
                    3,
                    decorrelators,
                    objects,
                    2,
                    points.saturating_mul(11),
                    1,
                    present_objects.saturating_mul(5),
                    sparse_objects.saturating_mul(decorrelators.saturating_add(5)),
                ]
                .into_iter()
                .fold(0_usize, usize::saturating_add);
                assert_eq!(
                    bits.len()
                        .checked_sub(read.dry_bits)
                        .and_then(|bits| bits.checked_sub(read.wet_bits)),
                    Some(control_bits),
                    "{label}"
                );
                match label {
                    "wet-sparse-3" => {
                        let wet_mask = [false, true, false, false, false, false, false];
                        assert_eq!(
                            (&read.masks, &read.wet_masks),
                            (
                                &vec![Some([true, true, true, true, false]), None],
                                &vec![Some(wet_mask), None]
                            ),
                            "wet 零行计入稀疏矩阵的节省，存在标志按 5 + K 计"
                        );
                    }
                    "wet-dt-nowet-7" => {
                        assert!(read.time_rows > 0, "dry 行可对上一帧取时间差分");
                        assert_eq!(read.wet_time_rows, 0, "没有 wet 前值时只用频率差分");
                    }
                    _ => {}
                }
                let cold = read_ajoc_parameters(&mut Reader::new(&bytes), objects, None);
                let first_time_rows = read
                    .time_rows
                    .saturating_add(read.wet_time_rows)
                    .saturating_sub(read.second.as_ref().map_or(0, |second| second.time_rows));
                if previous.is_some() && first_time_rows > 0 {
                    assert!(cold.is_err(), "{label}");
                } else if previous.is_none() {
                    assert_eq!(cold, Ok(read.clone()), "{label}");
                }
            }
            assert_eq!(format!("{:x}", hasher.finalize()), SHA256);
        }

        /// wet 子矩阵在写入前核对：去相关器个数在 1–7 之间，wet 与 dry 的数据点个数和对象数相同，所写去相关器与带数之外
        /// 的项为零点 20，粗量化只用偶数索引，缺席对象的 wet 行全为零点，wet 前值的对象数与 dry 相同。任何错误都不写出
        /// 一位，位数统计报同样的错误（ADR-0015 第 2、3 条）。
        #[test]
        fn wet_rows_are_checked_before_anything_is_written() {
            fn check(
                matrix: AjocDryMatrix<'_>,
                previous: Option<AjocPrevious<'_>>,
                expected: &Error,
            ) {
                let mut w = BitWriter::new(1024).expect("上限合法");
                assert_eq!(
                    write_ajoc(&mut w, matrix, 0, previous).as_ref(),
                    Err(expected)
                );
                assert_eq!(w.bit_len(), 0);
                assert_eq!(matrix.parameter_bits(previous).as_ref(), Err(expected));
            }
            fn set(
                rows: &mut [AjocWetRow],
                object: usize,
                decorrelator: usize,
                band: usize,
                value: u8,
            ) {
                *rows
                    .get_mut(object)
                    .and_then(|row| row.get_mut(decorrelator))
                    .and_then(|values| values.get_mut(band))
                    .expect("对象、去相关器和参数带") = value;
            }
            let fine = AjocQuantization::Fine;
            let rows = formula_rows(2, 7, &[]);
            let second_rows = vec![shifted_row(0, 7, false), shifted_row(1, 7, false)];
            let wet = wet_formula_rows(fine, 2, 7, 2, &[]);
            let second_wet = vec![
                wet_shifted_row(fine, 0, 7, 2, false),
                wet_shifted_row(fine, 1, 7, 2, false),
            ];
            let wet_matrix = |decorrelators: u8, rows, second| AjocWetMatrix {
                decorrelators,
                rows,
                second,
            };
            let matrix = |wet| AjocDryMatrix {
                bands: AjocBands::new(7).expect("表 78 的带数"),
                wet: Some(wet),
                ..AjocDryMatrix::dense(&rows)
            };
            let two_points = |wet| AjocDryMatrix {
                second: Some(AjocSecondPoint {
                    start: 16,
                    rows: &second_rows,
                }),
                ..matrix(wet)
            };
            let valid = matrix(wet_matrix(2, &wet, None));
            let mut w = BitWriter::new(1024).expect("上限合法");
            write_ajoc(&mut w, valid, 0, None).expect("合法");
            write_ajoc(
                &mut w,
                two_points(wet_matrix(2, &wet, Some(&second_wet))),
                0,
                None,
            )
            .expect("合法");
            // 去相关器个数。
            for decorrelators in [0, 8, 255] {
                let expected = Error::UnsupportedDecorrelatorCount {
                    decorrelators,
                    max: AJOC_MAX_DECORRELATORS,
                };
                check(
                    matrix(wet_matrix(decorrelators, &wet, None)),
                    None,
                    &expected,
                );
            }
            // 数据点与对象数。
            let short = wet.get(..1).expect("一个对象");
            check(
                matrix(wet_matrix(2, short, None)),
                None,
                &Error::AjocWetRowsMismatch {
                    point: 0,
                    objects: 2,
                    rows: 1,
                },
            );
            check(
                two_points(wet_matrix(2, &wet, None)),
                None,
                &Error::AjocWetPointMismatch {
                    dry_points: 2,
                    wet_points: 1,
                },
            );
            check(
                matrix(wet_matrix(2, &wet, Some(&second_wet))),
                None,
                &Error::AjocWetPointMismatch {
                    dry_points: 1,
                    wet_points: 2,
                },
            );
            check(
                two_points(wet_matrix(2, &wet, Some(short))),
                None,
                &Error::AjocWetRowsMismatch {
                    point: 1,
                    objects: 2,
                    rows: 1,
                },
            );
            // 所写去相关器与参数带之外的项。
            let mut beyond_rows = wet.clone();
            set(&mut beyond_rows, 1, 2, 0, 21);
            check(
                matrix(wet_matrix(2, &beyond_rows, None)),
                None,
                &Error::AjocUnusedWetNotZero {
                    point: 0,
                    object: 1,
                    decorrelator: 2,
                    band: 0,
                },
            );
            let mut beyond_bands = second_wet.clone();
            set(&mut beyond_bands, 0, 1, 7, 19);
            check(
                two_points(wet_matrix(2, &wet, Some(&beyond_bands))),
                None,
                &Error::AjocUnusedWetNotZero {
                    point: 1,
                    object: 0,
                    decorrelator: 1,
                    band: 7,
                },
            );
            // 粗量化的奇数索引。
            let coarse = AjocQuantization::Coarse;
            let coarse_rows = quantized_rows(coarse, 2, 7, &[]);
            let mut odd = wet_formula_rows(coarse, 2, 7, 2, &[]);
            set(&mut odd, 1, 1, 3, 13);
            let coarse_matrix = |wet| AjocDryMatrix {
                rows: &coarse_rows,
                quantization: coarse,
                ..matrix(wet)
            };
            check(
                coarse_matrix(wet_matrix(2, &odd, None)),
                None,
                &Error::AjocWetIndexNotCoarse {
                    point: 0,
                    object: 1,
                    decorrelator: 1,
                    band: 3,
                    index: 13,
                },
            );
            // 缺席对象的 wet 行，包括只在第二个数据点非零的情形。
            let silent = formula_rows(2, 7, &[(1, &[0, 1, 2, 3, 4])]);
            let silent_wet = wet_formula_rows(fine, 2, 7, 2, &[(1, &[0, 1])]);
            let absent = [false, true];
            fn absent_matrix<'a>(
                rows: &'a [AjocDryRow],
                absent: &'a [bool],
                wet: &'a [AjocWetRow],
                second: Option<&'a [AjocWetRow]>,
            ) -> AjocDryMatrix<'a> {
                AjocDryMatrix {
                    bands: AjocBands::new(7).expect("表 78 的带数"),
                    sparse: true,
                    absent: Some(absent),
                    second: second.map(|_| AjocSecondPoint { start: 16, rows }),
                    wet: Some(AjocWetMatrix {
                        decorrelators: 2,
                        rows: wet,
                        second,
                    }),
                    ..AjocDryMatrix::dense(rows)
                }
            }
            write_ajoc(
                &mut w,
                absent_matrix(&silent, &absent, &silent_wet, Some(&silent_wet)),
                0,
                None,
            )
            .expect("缺席对象全为零行");
            check(
                absent_matrix(&silent, &absent, &wet, None),
                None,
                &Error::AjocAbsentObjectNotSilent {
                    point: 0,
                    object: 1,
                },
            );
            check(
                absent_matrix(&silent, &absent, &silent_wet, Some(&wet)),
                None,
                &Error::AjocAbsentObjectNotSilent {
                    point: 1,
                    object: 1,
                },
            );
            // wet 前值的对象数。
            let previous = [Some(*rows.first().expect("对象 0")), None];
            let wet_previous = [None];
            check(
                valid,
                Some(AjocPrevious {
                    dry: &previous,
                    wet: Some(&wet_previous),
                    bands: None,
                }),
                &Error::AjocTimeReferenceMismatch {
                    objects: 2,
                    references: 1,
                },
            );
        }

        /// 按表 28 把 `bands` 带的一行展开到 64 个 QMF 子带（`TS103190-2:v1.3.1:5.7.3.1`）。
        fn expand(values: &[u8; AJOC_PARAMETER_BANDS], bands: AjocBands) -> [u8; 64] {
            bands
                .subband_bands()
                .map(|band| *values.get(usize::from(band)).expect("表 28 的参数带"))
        }

        /// 与原型的 `widen` 相同：由 `from` 带的一行构造 `to` 带的一行，`to` 带的每个参数带取其首个子带所在 `from` 带
        /// 的值，带外为 `zero`。`to` 带细分 `from` 带时两者展开相同。
        fn widen(
            values: &[u8; AJOC_PARAMETER_BANDS],
            from: usize,
            to: usize,
            zero: u8,
        ) -> [u8; AJOC_PARAMETER_BANDS] {
            let source = AjocBands::new(from).expect("表 78 的带数").subband_bands();
            let target = AjocBands::new(to).expect("表 78 的带数").subband_bands();
            core::array::from_fn(|band| {
                target
                    .iter()
                    .position(|&first| usize::from(first) == band)
                    .map_or(zero, |subband| {
                        let source_band = source.get(subband).expect("64 个子带");
                        *values.get(usize::from(*source_band)).expect("参数带")
                    })
            })
        }

        /// 原型 `row(o, c, k)` 的五路：按 `quantization` 取码值，以细量化索引表示，`k` 带之外为 50。
        fn object_rows(quantization: AjocQuantization, o: usize, k: usize) -> AjocDryRow {
            *quantized_rows(quantization, o.checked_add(1).expect("小值"), k, &[])
                .last()
                .expect("对象 o")
        }

        /// 原型的 `widened`：对象 o 的 `k` 带公式行按 [`widen`] 写成 `bands` 带。
        fn widened(quantization: AjocQuantization, o: usize, k: usize, bands: usize) -> AjocDryRow {
            object_rows(quantization, o, k).map(|values| widen(&values, k, bands, FINE_DRY_ZERO))
        }

        /// 原型的 `anchor`：第 0 路前 `bands` 项为细量化索引 `index`，其余四路为零行。
        fn anchor(index: u8, bands: usize) -> AjocDryRow {
            let mut row = [[FINE_DRY_ZERO; AJOC_PARAMETER_BANDS]; AJOC_CORE_CHANNELS];
            for value in row.first_mut().expect("第 0 路").iter_mut().take(bands) {
                *value = index;
            }
            row
        }

        /// 前几项依次为 `values`、其余为 50 的一路。
        fn channel(values: &[u8]) -> [u8; AJOC_PARAMETER_BANDS] {
            core::array::from_fn(|band| values.get(band).copied().unwrap_or(FINE_DRY_ZERO))
        }

        /// 任意两种带数之间的改写与逐子带比较一致：展开相同时给出 `to` 带的行、带外为零点，否则为 `None`
        /// （ADR-0016 第 2 条）。行取自各带数的公式行和常数行再改写成 `from` 带，覆盖可表示与不可表示两种情形。
        #[test]
        fn regrouping_agrees_with_the_subband_expansion() {
            let counts = [23, 15, 12, 9, 7, 5, 3, 1];
            let mut outcomes = [0_usize; 2];
            for from in counts {
                let from_bands = AjocBands::new(from).expect("表 78 的带数");
                for source in counts {
                    let sources = object_rows(AjocQuantization::Fine, 3, source)
                        .into_iter()
                        .chain([channel(&[37; 23])]);
                    for values in sources {
                        let row = widen(&values, source, from, FINE_DRY_ZERO);
                        for to in counts {
                            let to_bands = AjocBands::new(to).expect("表 78 的带数");
                            let regrouped = regroup_bands(&row, from_bands, to_bands, 7);
                            let subbands = expand(&row, from_bands);
                            // 逐个 to 带收集其各子带的值，只有一个值时才可表示。
                            let expected = (0..to)
                                .map(|band| {
                                    let mut seen = subbands
                                        .iter()
                                        .zip(to_bands.subband_bands())
                                        .filter(|&(_, b)| usize::from(b) == band)
                                        .map(|(&value, _)| value);
                                    let first = seen.next().expect("参数带非空");
                                    seen.all(|value| value == first).then_some(first)
                                })
                                .collect::<Option<Vec<u8>>>();
                            match expected {
                                Some(expected) => {
                                    let row = regrouped.expect("展开相同");
                                    let (written, beyond) = row.split_at(to);
                                    assert_eq!(written, expected.as_slice(), "{from}→{to}");
                                    assert!(beyond.iter().all(|&value| value == 7), "{from}→{to}");
                                    assert_eq!(expand(&row, to_bands), subbands, "{from}→{to}");
                                    outcomes[0] = outcomes[0].saturating_add(1);
                                }
                                None => {
                                    assert_eq!(regrouped, None, "{from}→{to}");
                                    outcomes[1] = outcomes[1].saturating_add(1);
                                }
                            }
                        }
                    }
                }
            }
            assert!(outcomes.iter().all(|&count| count > 0), "{outcomes:?}");
            // 7 带与 3、5 带互不嵌套的两个例子。
            let seven = AjocBands::new(7).expect("表 78 的带数");
            let [three, five] = [3, 5].map(|count| AjocBands::new(count).expect("表 78 的带数"));
            let first = channel(&[30, 30, 30, 30, 30, 80, 80]);
            let second = channel(&[10, 60, 60, 60, 60, 60, 90]);
            assert_eq!(
                regroup_bands(&first, seven, three, 50),
                Some(channel(&[30, 30, 80]))
            );
            assert_eq!(regroup_bands(&first, seven, five, 50), None);
            assert_eq!(
                regroup_bands(&second, seven, five, 50),
                Some(channel(&[10, 60, 60, 60, 90]))
            );
            assert_eq!(regroup_bands(&second, seven, three, 50), None);
        }

        /// 带数约简原型的一个用例（ADR-0016 M8-4）。各数据点的行按流的带数 `bands` 给出；`previous` 为解码端前值及
        /// 上一帧各对象写出的带数，前值的行按各自的带数给出，`None` 为 I 帧。
        struct ReducedCase {
            label: &'static str,
            bands: usize,
            rows: Vec<AjocDryRow>,
            second: Option<Vec<AjocDryRow>>,
            sparse: bool,
            absent: Vec<bool>,
            quantization: AjocQuantization,
            previous: Option<(Vec<Option<AjocDryRow>>, Vec<usize>)>,
        }

        /// `tools/check_ajoc_huffman.py` 的九个带数约简用例：固定增益的锚点、由 7 带或 3 带写成的 23 带行、逐带变化
        /// 的行和零行，7 带与 3、5 带不嵌套的行，缺席、粗量化、两个数据点和依赖帧。
        fn reduced_cases() -> Vec<ReducedCase> {
            let fine = AjocQuantization::Fine;
            let coarse = AjocQuantization::Coarse;
            let silent = [[FINE_DRY_ZERO; AJOC_PARAMETER_BANDS]; AJOC_CORE_CHANNELS];
            let zero = [FINE_DRY_ZERO; AJOC_PARAMETER_BANDS];
            let near = |o: usize, k: usize| quantized_shifted_row(fine, o, k, false);
            let case =
                |label, bands, rows: Vec<AjocDryRow>, sparse, absent: Vec<bool>| ReducedCase {
                    label,
                    bands,
                    rows,
                    second: None,
                    sparse,
                    absent,
                    quantization: fine,
                    previous: None,
                };
            let mixed = vec![
                anchor(70, 23),
                widened(fine, 1, 7, 23),
                object_rows(fine, 2, 23),
                silent,
                widened(fine, 4, 3, 23),
            ];
            let first_point = vec![
                anchor(70, 23),
                widened(fine, 1, 7, 23),
                widened(fine, 2, 3, 23),
            ];
            vec![
                case("reduce-mixed-23", 23, mixed.clone(), false, vec![false; 5]),
                case("reduce-sparse-23", 23, mixed, true, vec![false; 5]),
                case(
                    "reduce-nonnested-7",
                    7,
                    vec![
                        [
                            channel(&[30, 30, 30, 30, 30, 80, 80]),
                            zero,
                            zero,
                            zero,
                            zero,
                        ],
                        [
                            channel(&[10, 60, 60, 60, 60, 60, 90]),
                            channel(&[45; 7]),
                            zero,
                            zero,
                            zero,
                        ],
                        object_rows(fine, 2, 7),
                    ],
                    true,
                    vec![false; 3],
                ),
                case(
                    "reduce-absent-5",
                    5,
                    vec![
                        [channel(&[20; 5]), channel(&[64; 5]), zero, zero, zero],
                        silent,
                        object_rows(fine, 2, 5),
                    ],
                    true,
                    vec![false, true, false],
                ),
                case(
                    "reduce-3",
                    3,
                    vec![anchor(40, 3), object_rows(fine, 1, 3)],
                    false,
                    vec![false; 2],
                ),
                ReducedCase {
                    previous: Some((
                        vec![
                            Some(anchor(68, 1)),
                            Some(widened(fine, 1, 7, 23)),
                            Some(near(2, 7)),
                            None,
                            Some(anchor(70, 3)),
                            Some(anchor(70, 3)),
                            Some(silent),
                        ],
                        vec![1, 23, 7, 23, 3, 3, 3],
                    )),
                    ..case(
                        "reduce-dt-23",
                        23,
                        vec![
                            anchor(70, 23),
                            widened(fine, 1, 7, 23),
                            widened(fine, 2, 7, 23),
                            widened(fine, 3, 3, 23),
                            anchor(74, 23),
                            anchor(72, 23),
                            silent,
                        ],
                        true,
                        vec![false; 7],
                    )
                },
                ReducedCase {
                    quantization: coarse,
                    ..case(
                        "reduce-coarse-23",
                        23,
                        vec![
                            anchor(70, 23),
                            widened(coarse, 1, 7, 23),
                            object_rows(coarse, 2, 23),
                        ],
                        true,
                        vec![false; 3],
                    )
                },
                ReducedCase {
                    second: Some(vec![anchor(72, 23), near(1, 23), widened(fine, 2, 7, 23)]),
                    ..case(
                        "reduce-two-23",
                        23,
                        first_point.clone(),
                        false,
                        vec![false; 3],
                    )
                },
                ReducedCase {
                    second: Some(vec![
                        anchor(72, 23),
                        near(1, 7).map(|values| widen(&values, 7, 23, FINE_DRY_ZERO)),
                        widened(fine, 2, 7, 23),
                    ]),
                    previous: Some((
                        vec![
                            Some(anchor(68, 1)),
                            Some(object_rows(fine, 1, 7)),
                            Some(widened(fine, 2, 3, 12)),
                        ],
                        vec![1, 7, 12],
                    )),
                    ..case("reduce-two-dt-23", 23, first_point, true, vec![false; 3])
                },
            ]
        }

        /// 九个带数约简用例的 `ajoc()` 与测试外原型 `tools/check_ajoc_huffman.py` 逐位相同（ADR-0016 第 2、3、7 条）：
        /// 各对象写出原型所选的 `ajoc_num_bands_code`，位数统计和所报的带数与读回一致。按上一帧的带数独立读回后，各行
        /// 展开到 64 个 QMF 子带与输入相同；读端断言带数改变的对象不对上一帧做时间差分。
        #[test]
        fn reduced_ajoc_syntax_matches_the_independent_prototype() {
            const BITS: [(&str, usize, &[usize]); 9] = [
                ("reduce-mixed-23", 1453, &[1, 7, 23, 1, 3]),
                ("reduce-sparse-23", 1453, &[1, 7, 23, 1, 3]),
                ("reduce-nonnested-7", 447, &[3, 5, 7]),
                ("reduce-absent-5", 280, &[1, 5, 5]),
                ("reduce-3", 188, &[1, 3]),
                ("reduce-dt-23", 495, &[1, 23, 7, 3, 1, 3, 1]),
                ("reduce-coarse-23", 1570, &[1, 7, 23]),
                ("reduce-two-23", 1895, &[1, 23, 12]),
                ("reduce-two-dt-23", 609, &[1, 7, 12]),
            ];
            const SHA256: &str = "e7834cc1bff95e8a574ee59c548995ec6b106dd395c83be81a5a8b1327d8c1f5";

            let mut hasher = Sha256::new();
            for (case, (expected, bit_len, expected_bands)) in reduced_cases().into_iter().zip(BITS)
            {
                let label = case.label;
                assert_eq!(label, expected);
                let bands = AjocBands::new(case.bands).expect("表 78 的带数");
                let new_bands = |count: usize| AjocBands::new(count).expect("表 78 的带数");
                let previous_bands: Option<Vec<AjocBands>> = case
                    .previous
                    .as_ref()
                    .map(|(_, counts)| counts.iter().copied().map(new_bands).collect());
                let previous = case.previous.as_ref().map(|(rows, _)| AjocPrevious {
                    dry: rows,
                    wet: None,
                    bands: previous_bands.as_deref(),
                });
                let matrix = AjocDryMatrix {
                    rows: &case.rows,
                    bands,
                    sparse: case.sparse,
                    absent: Some(&case.absent),
                    quantization: case.quantization,
                    second: case
                        .second
                        .as_deref()
                        .map(|rows| AjocSecondPoint { start: 16, rows }),
                    wet: None,
                    reduce_bands: true,
                };
                let mut w = BitWriter::new(1024).expect("上限合法");
                write_ajoc(&mut w, matrix, 0, previous).expect("可写");
                let bits = w.bit_string();
                assert_eq!(bits.len(), bit_len, "{label}");
                hasher.update(format!("{label}:{bits}\n"));
                w.byte_align();
                let bytes = w.finish().expect("已对齐");
                let objects = case.rows.len();
                let written: Vec<Option<AjocBands>> = expected_bands
                    .iter()
                    .zip(&case.absent)
                    .map(|(&count, &absent)| (!absent).then(|| new_bands(count)))
                    .collect();
                let codes: Option<Vec<Option<u8>>> = previous_bands
                    .as_ref()
                    .map(|all| all.iter().map(|bands| Some(bands.code())).collect());
                let read_previous = previous.map(|previous| ReadPrevious {
                    dry: previous.dry,
                    wet: None,
                    bands: codes.as_deref(),
                });
                let read = read_ajoc_parameters(&mut Reader::new(&bytes), objects, read_previous)
                    .expect("前值齐全");
                assert_eq!(
                    read.bands_codes,
                    written
                        .iter()
                        .map(|bands| bands.map(AjocBands::code))
                        .collect::<Vec<_>>(),
                    "{label}"
                );
                assert_eq!(
                    matrix.object_bands(previous).expect("可计"),
                    written,
                    "{label}"
                );
                // 展开到 64 个子带后，两个数据点的各行都与输入相同。
                let points = core::iter::once((&read.rows, &case.rows)).chain(
                    read.second
                        .as_ref()
                        .map(|second| &second.rows)
                        .zip(case.second.as_ref()),
                );
                for (read_rows, rows) in points {
                    for ((read_row, row), written) in read_rows.iter().zip(rows).zip(&written) {
                        for (read_values, values) in read_row.iter().zip(row) {
                            assert_eq!(
                                expand(read_values, written.unwrap_or(bands)),
                                expand(values, bands),
                                "{label}"
                            );
                        }
                    }
                }
                assert_eq!(
                    matrix.parameter_bits(previous).expect("可计").dry,
                    read.dry_bits,
                    "{label}"
                );
                // 6 位固定字段、每个数据点 11 位、每对象一个存在标志，每个存在对象 5 位配置，稀疏对象另有 5 位掩码。
                let points = if case.second.is_some() { 2 } else { 1 };
                let present = written.iter().flatten().count();
                let sparse = read.masks.iter().flatten().count();
                let control_bits = [
                    6,
                    points * 11,
                    objects,
                    present.saturating_add(sparse).saturating_mul(5),
                ]
                .into_iter()
                .fold(0_usize, usize::saturating_add);
                assert_eq!(
                    bits.len().checked_sub(read.dry_bits),
                    Some(control_bits),
                    "{label}"
                );
                match label {
                    // 零行对象写单带稠密矩阵和写多带稀疏矩阵都是 5 位，取较少的带数；锚点的单带零行只省 4 位。
                    "reduce-sparse-23" => assert_eq!(read.masks, [None; 5], "{label}"),
                    // 依赖帧的单带零行连同 diff_type 占 2 位，四行合计多于掩码的 5 位。对象 4 改写单带，只用频率差分；
                    // 对象 5 仍写 3 带，对上一帧做时间差分。
                    "reduce-dt-23" => {
                        let anchor_mask = Some([true, false, false, false, false]);
                        assert_eq!(
                            read.masks,
                            [
                                anchor_mask,
                                None,
                                None,
                                None,
                                anchor_mask,
                                anchor_mask,
                                Some([false; 5])
                            ],
                            "{label}"
                        );
                        assert!(read.time_rows > 0, "{label}");
                    }
                    _ => {}
                }
                // 第一个数据点不对上一帧做时间差分时，不给前值也能完整读回。
                let cold = read_ajoc_parameters(&mut Reader::new(&bytes), objects, None);
                let first_time_rows = read
                    .time_rows
                    .saturating_sub(read.second.as_ref().map_or(0, |second| second.time_rows));
                if first_time_rows > 0 {
                    assert!(cold.is_err(), "{label}");
                } else {
                    assert_eq!(cold, Ok(read.clone()), "{label}");
                }
            }
            assert_eq!(format!("{:x}", hasher.finalize()), SHA256);
        }

        /// 带数约简在写入前核对：与去相关器同用时报错，前值的带数与对象数不符时报错，任何错误都不写出一位；不能改写的
        /// 行保持流的带数，上一帧带数不同的对象不对其做时间差分（ADR-0016 第 2、3 条）。
        #[test]
        fn band_reduction_is_checked_before_anything_is_written() {
            let varying = object_rows(AjocQuantization::Fine, 1, 23);
            let rows = vec![anchor(70, 23), varying];
            let reduced = AjocDryMatrix {
                reduce_bands: true,
                ..AjocDryMatrix::dense(&rows)
            };
            let wet = vec![[[FINE_WET_ZERO; AJOC_PARAMETER_BANDS]; AJOC_MAX_DECORRELATORS]; 2];
            let with_wet = AjocDryMatrix {
                wet: Some(AjocWetMatrix {
                    decorrelators: 1,
                    rows: &wet,
                    second: None,
                }),
                ..reduced
            };
            let previous = [Some(anchor(70, 1)), Some(varying)];
            let one_band = [AjocBands::new(1).expect("表 78 的带数")];
            let short = AjocPrevious {
                dry: &previous,
                wet: None,
                bands: Some(&one_band),
            };
            for (matrix, previous, expected) in [
                (with_wet, None, Error::AjocBandReductionWithDecorrelators),
                (
                    reduced,
                    Some(short),
                    Error::AjocTimeReferenceMismatch {
                        objects: 2,
                        references: 1,
                    },
                ),
            ] {
                let mut w = BitWriter::new(64).expect("上限合法");
                assert_eq!(write_ajoc(&mut w, matrix, 0, previous), Err(expected));
                assert_eq!(w.bit_len(), 0);
                assert_eq!(matrix.parameter_bits(previous), Err(expected));
            }
            // 对象 0 本帧写单带、上一帧写 23 带：前值的第 0 带等于本帧的值，也只用频率差分。对象 1 两帧都是 23 带，
            // 前值与本帧相同，各行做时间差分。
            let full = [AjocBands::FULL; 2];
            let previous = [Some(anchor(70, 23)), Some(varying)];
            let linked = AjocPrevious {
                dry: &previous,
                wet: None,
                bands: Some(&full),
            };
            let mut w = BitWriter::new(256).expect("上限合法");
            write_ajoc(&mut w, reduced, 0, Some(linked)).expect("可写");
            w.byte_align();
            let bytes = w.finish().expect("已对齐");
            let codes = [Some(0), Some(0)];
            let read = read_ajoc_parameters(
                &mut Reader::new(&bytes),
                2,
                Some(ReadPrevious {
                    dry: &previous,
                    wet: None,
                    bands: Some(&codes),
                }),
            )
            .expect("前值齐全");
            assert_eq!(read.bands_codes, [Some(7), Some(0)]);
            assert_eq!(read.time_rows, AJOC_CORE_CHANNELS);
            // 不约简时，对象 0 的第 0 路也对上一帧做时间差分；零行两种差分等长，仍取频率差分。
            let mut w = BitWriter::new(256).expect("上限合法");
            write_ajoc(&mut w, AjocDryMatrix::dense(&rows), 0, Some(linked)).expect("可写");
            w.byte_align();
            let bytes = w.finish().expect("已对齐");
            let read = read_ajoc_parameters(
                &mut Reader::new(&bytes),
                2,
                Some(ReadPrevious {
                    dry: &previous,
                    wet: None,
                    bands: Some(&codes),
                }),
            )
            .expect("前值齐全");
            assert_eq!(read.bands_codes, [Some(0), Some(0)]);
            assert_eq!(read.time_rows, AJOC_CORE_CHANNELS + 1);
        }

        /// 两个数据点的写法与一个数据点只差第二个数据点：控制字段多 11 位，`ajoc_num_dpoints` 改为 2，第一个数据点的
        /// 码字不变，各对象的第二个数据点紧接其第一个数据点（ADR-0014 第 2 条）。
        #[test]
        fn the_second_point_follows_each_object_after_the_first() {
            let rows = formula_rows(2, 7, &[]);
            let second_rows = vec![shifted_row(0, 7, false), shifted_row(1, 7, false)];
            let one = AjocDryMatrix {
                bands: AjocBands::new(7).expect("表 78 的带数"),
                ..AjocDryMatrix::dense(&rows)
            };
            let two = AjocDryMatrix {
                second: Some(AjocSecondPoint {
                    start: 16,
                    rows: &second_rows,
                }),
                ..one
            };
            let bits = |matrix: AjocDryMatrix<'_>| {
                let mut w = BitWriter::new(1024).expect("上限合法");
                write_ajoc(&mut w, matrix, 0, None).expect("可写");
                w.bit_string()
            };
            let single = bits(one);
            let double = bits(two);
            // ajoc_num_decorr、两个存在标志之后是 ajoc_num_dpoints，再是各数据点的起始时隙和斜坡长度。
            assert_eq!(single.get(5..18), Some(concat!("01", "00000", "000000")));
            assert_eq!(
                double.get(5..29),
                Some(concat!("10", "00000", "000000", "10000", "000000"))
            );
            // 两个对象的配置各 5 位，然后是 ajoc_b_nodt。
            assert_eq!(single.get(18..29), double.get(29..40));
            let row_bits = |values: &[u8]| {
                let mut w = BitWriter::new(1024).expect("上限合法");
                write_ajoc_huff_data(
                    &mut w,
                    AjocMatrix::Dry,
                    AjocQuantization::Fine,
                    values,
                    AjocDiffCoding::ImplicitFrequency,
                )
                .expect("可写");
                w.bit_string()
            };
            let mut expected = double.get(..40).expect("控制字段").to_owned();
            for (first, second) in rows.iter().zip(&second_rows) {
                for values in first {
                    expected.push_str(&row_bits(values.get(..7).expect("7 带")));
                }
                for values in second {
                    expected.push('0'); // diff_type = DIFF_FREQ
                    expected.push_str(&row_bits(values.get(..7).expect("7 带")));
                }
            }
            assert_eq!(double, expected);
            let single_data: usize = rows
                .iter()
                .flatten()
                .map(|values| row_bits(values.get(..7).expect("7 带")).len())
                .sum();
            assert_eq!(single.len(), 29_usize.saturating_add(single_data));
        }

        /// 第二个数据点的行在写入前与第一个数据点按同样的规则核对，错误带出数据点序号；起始时隙须在第一个数据点之后且
        /// 不超过 31。任何错误都不写出一位，位数统计报同样的错误（ADR-0014 第 2 条）。
        #[test]
        fn second_points_are_checked_before_anything_is_written() {
            fn matrix<'a>(rows: &'a [AjocDryRow], second: &'a [AjocDryRow]) -> AjocDryMatrix<'a> {
                AjocDryMatrix {
                    bands: AjocBands::new(7).expect("表 78 的带数"),
                    second: Some(AjocSecondPoint {
                        start: 16,
                        rows: second,
                    }),
                    ..AjocDryMatrix::dense(rows)
                }
            }
            fn check(matrix: AjocDryMatrix<'_>, start: u8, expected: &Error) {
                let mut w = BitWriter::new(1024).expect("上限合法");
                assert_eq!(
                    write_ajoc(&mut w, matrix, start, None).as_ref(),
                    Err(expected)
                );
                assert_eq!(w.bit_len(), 0);
            }
            let rows = formula_rows(2, 7, &[]);
            let second = vec![shifted_row(0, 7, false), shifted_row(1, 7, false)];
            // 对象数不同。
            let short = second.get(..1).expect("一个对象");
            let expected = Error::AjocSecondPointMismatch {
                objects: 2,
                rows: 1,
            };
            check(matrix(&rows, short), 0, &expected);
            assert_eq!(matrix(&rows, short).dry_bits(None), Err(expected));
            // 起始时隙。
            let valid = matrix(&rows, &second);
            let starting = |start: u8| AjocDryMatrix {
                second: Some(AjocSecondPoint {
                    start,
                    rows: &second,
                }),
                ..valid
            };
            for (first, start) in [(0, 0), (5, 5), (5, 4), (0, 32), (0, 63)] {
                let expected = Error::AjocDataPointStartOutOfRange {
                    first,
                    second: start,
                };
                check(starting(start), first, &expected);
            }
            for (first, start) in [(0, 1), (0, 31), (30, 31)] {
                let mut w = BitWriter::new(1024).expect("上限合法");
                write_ajoc(&mut w, starting(start), first, None).expect("起始时隙合法");
            }
            // 所写带之外的项。
            let mut extra = second.clone();
            *extra
                .get_mut(1)
                .and_then(|row| row.get_mut(3))
                .and_then(|values| values.get_mut(7))
                .expect("对象 1 第 3 路第 7 带") = 51;
            let expected = Error::AjocUnusedBandNotZero {
                point: 1,
                object: 1,
                channel: 3,
                band: 7,
            };
            check(matrix(&rows, &extra), 0, &expected);
            assert_eq!(matrix(&rows, &extra).dry_bits(None), Err(expected));
            // 粗量化的奇数索引。
            let coarse_rows = quantized_rows(AjocQuantization::Coarse, 2, 7, &[]);
            let mut odd = coarse_rows.clone();
            *odd.get_mut(0)
                .and_then(|row| row.get_mut(4))
                .and_then(|values| values.get_mut(2))
                .expect("对象 0 第 4 路第 2 带") = 33;
            let odd = AjocDryMatrix {
                quantization: AjocQuantization::Coarse,
                ..matrix(&coarse_rows, &odd)
            };
            let expected = Error::AjocIndexNotCoarse {
                point: 1,
                object: 0,
                channel: 4,
                band: 2,
                index: 33,
            };
            check(odd, 0, &expected);
            assert_eq!(odd.dry_bits(None), Err(expected));
            // 缺席对象须在两个数据点都为零：对象 1 只在第二个数据点有参数。
            let silent = formula_rows(2, 7, &[(1, &[0, 1, 2, 3, 4])]);
            let mut onset = silent.clone();
            *onset.get_mut(1).expect("对象 1") = shifted_row(1, 7, false);
            let flags = [false, true];
            let absent = AjocDryMatrix {
                sparse: true,
                absent: Some(&flags),
                ..matrix(&silent, &onset)
            };
            let expected = Error::AjocAbsentObjectNotSilent {
                point: 1,
                object: 1,
            };
            check(absent, 0, &expected);
            assert_eq!(absent.dry_bits(None), Err(expected));
            // 两个数据点都为零时照常写作缺席。
            let mut w = BitWriter::new(1024).expect("上限合法");
            let both = AjocDryMatrix {
                second: Some(AjocSecondPoint {
                    start: 16,
                    rows: &silent,
                }),
                ..absent
            };
            write_ajoc(&mut w, both, 0, None).expect("缺席对象在两个数据点都为零");
        }
    }

    /// ADR-0010 动态核心的独立 LFE。
    #[cfg(feature = "ajoc-tables")]
    mod lfe {
        use sha2::{Digest, Sha256};

        use super::*;
        use crate::oamd::tests::{at, props};
        use crate::oamd::{OamdBlock, ObjectGain};

        /// 全零谱的 `mono_data(1)`：3 位 `max_sfb[0] = 0`，8 位参考比例因子 121，`b_snf_data_exists = 0`。
        const LFE_BITS: &str = "000011110010";

        fn zero_core() -> [LongFrameSpectrum; AJOC_CORE_CHANNELS] {
            [126; AJOC_CORE_CHANNELS].map(LongFrameSpectrum::zero)
        }

        fn rows() -> Vec<AjocDryRow> {
            vec![[[60; AJOC_PARAMETER_BANDS]; AJOC_CORE_CHANNELS]]
        }

        fn envelopes() -> [AspxEnvelope; AJOC_CORE_CHANNELS] {
            [AspxEnvelope::new(0, 29).expect("索引合法"); AJOC_CORE_CHANNELS]
        }

        /// 一个中置对象的上混 OAMD，`blocks` 依次为块偏移因子和 X 码。
        fn upmix(sample_offset: u8, blocks: &[(u8, u8)]) -> OamdFrame {
            let blocks = blocks
                .iter()
                .map(|&(factor, x)| {
                    OamdBlock::new(factor, 0, vec![props(ObjectGain::UNITY, at(x, 0, 0))])
                        .expect("块合法")
                })
                .collect();
            OamdFrame::new(sample_offset, blocks).expect("帧合法")
        }

        fn audio_bits(aspx: bool, lfe: Option<&LongFrameSpectrum>, iframe: bool) -> String {
            let core = zero_core();
            let rows = rows();
            let envelopes = envelopes();
            let core_oamd = dynamic_core_oamd(AjocCoreLayout::Five).expect("核心 OAMD 合法");
            // 依赖帧的上混块在采样 32。
            let metadata = upmix(0, &[(u8::from(!iframe), 31)]);
            let content = AjocContent {
                core: &core,
                core_oamd: Some(&core_oamd),
                dry: AjocDryMatrix::dense(&rows),
                oamd: &metadata,
                iframe,
                aspx: aspx.then_some(AspxCore {
                    envelopes: &envelopes,
                    settings: &M4_2_ASPX_SETTINGS,
                }),
                lfe,
                links: FrameLinks::NONE,
            };
            let mut w = BitWriter::new(1024).expect("上限合法");
            write_audio_data_ajoc(&mut w, content, 0, ObjectTrim::Disabled).expect("放得下");
            w.bit_string()
        }

        /// 从 `audio_data_ajoc` 开头起算，活动掩码标志后：SIMPLE 的 LFE 紧接 1 位模式，A-SPX 的 I 帧另隔 15 位
        /// `aspx_config()` 和 3 位压扩控制，依赖帧只隔压扩控制（ADR-0010 第 6 条）。去掉 LFE 后，同一位置是后方一对。
        #[test]
        fn lfe_mono_data_follows_the_codec_configuration() {
            let lfe = LongFrameSpectrum::zero(121);
            for (aspx, iframe, offset) in [
                (false, true, 2),
                (false, false, 2),
                (true, true, 20),
                (true, false, 5),
            ] {
                let with = audio_bits(aspx, Some(&lfe), iframe);
                let without = audio_bits(aspx, None, iframe);
                assert_eq!(
                    with.get(offset..offset + 12),
                    Some(LFE_BITS),
                    "{aspx} {iframe}"
                );
                assert_eq!(with.get(..offset), without.get(..offset));
                let rest = offset + LFE_BITS.len();
                assert_eq!(with.get(rest..rest + 8), without.get(offset..offset + 8));
            }
        }

        /// LFE 走非动态分支：I 帧第 0 块为 `0 1 1 0000 10000000`，其余块先写 `b_basic_info_reuse = 0`。
        #[test]
        fn lfe_blocks_lead_both_oamd() {
            let block = |no_delta: bool| {
                let reuse = if no_delta { "" } else { "0" };
                format!("0{reuse}11000010000000")
            };
            let metadata = upmix(0, &[(0, 31), (1, 62)]);
            for independent in [true, false] {
                let mut w = BitWriter::new(16).expect("上限合法");
                write_lfe_dyndata(
                    &mut w,
                    &metadata,
                    independent,
                    ObjectTrim::Disabled,
                    OamdCoding::Explicit,
                )
                .expect("放得下");
                assert_eq!(w.bit_string(), block(independent) + &block(false));
            }
            let mut w = BitWriter::new(16).expect("上限合法");
            write_lfe_dyndata(
                &mut w,
                &metadata,
                true,
                ObjectTrim::Default,
                OamdCoding::Explicit,
            )
            .expect("放得下");
            assert_eq!(w.bit_string(), "0100010");
            // 两份 OAMD 各多一个 LFE 对象：I 帧单块各 15 位，全帧多出 LFE 的 12 位 mono_data(1)。
            let lfe = LongFrameSpectrum::zero(121);
            let growth = |iframe| {
                audio_bits(false, Some(&lfe), iframe).len() - audio_bits(false, None, iframe).len()
            };
            assert_eq!(growth(true), 12 + 15 + 15);
            assert_eq!(growth(false), 12 + 16 + 16);
        }

        #[test]
        fn toc_declares_the_lfe() {
            let core = zero_core();
            let lfe = LongFrameSpectrum::zero(121);
            let metadata = upmix(0, &[(0, 31)]);
            for (aspx, with_lfe) in [(false, false), (false, true), (true, false), (true, true)] {
                let envelopes = envelopes();
                let frame = write_dynamic_ajoc_frame(
                    SequenceCounter::FIRST,
                    DynamicCore {
                        spectra: &core,
                        aspx: aspx.then_some(&envelopes),
                        lfe: with_lfe.then_some(&lfe),
                    },
                    AjocDryMatrix::dense(&rows()),
                    &metadata,
                    1024,
                )
                .expect("放得下");
                // b_lfe 在 TOC 的第 63 位，紧接 b_static_dmx = 0。
                let byte = frame.get(7).copied().unwrap_or_default();
                assert_eq!(byte & 1 != 0, with_lfe);
                assert_eq!(frame.get(8).map(|byte| byte & 0x80), Some(0));
                assert_eq!(
                    ajoc_sample_info(&frame),
                    Some(AjocSampleInfo {
                        downmix: AjocDownmix::Dynamic,
                        core_layout: AjocCoreLayout::Five,
                        objects: 1,
                        independent: true,
                        aspx,
                        lfe: with_lfe,
                        constant_rate: false,
                        md_compat: 1,
                    })
                );
            }
            // 静态核心的 5.1 不在本子集内，读回时拒绝。
            let mut static_frame = write_ajoc_frame(
                SequenceCounter::FIRST,
                AjocDownmix::Static,
                &core,
                &rows(),
                &metadata,
                1024,
            )
            .expect("放得下");
            if let Some(byte) = static_frame.get_mut(7) {
                *byte |= 1;
            }
            assert_eq!(ajoc_sample_info(&static_frame), None);
        }

        #[test]
        fn lfe_bands_are_limited_to_seven() {
            let core = zero_core();
            let wide =
                LongFrameSpectrum::from_coded(8, 100, BitWriter::empty(), BitWriter::empty());
            let result = write_dynamic_ajoc_frame(
                SequenceCounter::FIRST,
                DynamicCore {
                    spectra: &core,
                    aspx: None,
                    lfe: Some(&wide),
                },
                AjocDryMatrix::dense(&rows()),
                &upmix(0, &[(0, 31)]),
                1024,
            );
            assert_eq!(result, Err(Error::LfeBandsOutOfRange { max_sfb: 8 }));
        }

        /// `docs/verification/m5-lfe-controls-8226468.json` 的双块正对照：I 帧的上混块在采样 0、32，依赖帧在 32、64，
        /// 中置对象的 X 码依次为 31、62、0、31，LFE 在两份 OAMD 的对象 0。ICLForge 读回 I 帧第二个 LFE 块的复用位为 0。
        #[test]
        fn two_block_lfe_controls_match_the_registered_hashes() {
            let core = zero_core();
            let lfe = LongFrameSpectrum::zero(121);
            let envelopes = envelopes();
            for (aspx, expected) in [
                (
                    None,
                    "aba0d1eb3cae11026cd9f98809db3917334c968fbe1483db98e4892b2fdff491",
                ),
                (
                    Some(&envelopes),
                    "047585b94f9b0288b9e887b6562a7d3b3fb99c7faa96b40c48b26a21e5e9d804",
                ),
            ] {
                let mut stream = Vec::new();
                let mut counter = SequenceCounter::FIRST;
                for metadata in [upmix(0, &[(0, 31), (1, 62)]), upmix(0, &[(1, 0), (2, 31)])] {
                    let raw = write_dynamic_ajoc_frame(
                        counter,
                        DynamicCore {
                            spectra: &core,
                            aspx,
                            lfe: Some(&lfe),
                        },
                        AjocDryMatrix::dense(&rows()),
                        &metadata,
                        1024,
                    )
                    .expect("放得下");
                    stream.extend(crate::write_sync_frame(&raw).expect("同步帧"));
                    counter = counter.next();
                }
                assert_eq!(format!("{:x}", Sha256::digest(&stream)), expected);
            }
        }

        /// 同一记录的负对照：只在 I 帧中去掉上混 OAMD 第二个 LFE 块的 `b_basic_info_reuse`，重算长度、对齐和 CRC。
        /// 解码端会把其后的 `b_default_basic_info_md = 1` 读成复用。写帧器写不出这种帧，由测试逐段拼出。
        #[test]
        fn omitted_reuse_bit_matches_the_registered_negative_controls() {
            let core = zero_core();
            let lfe = LongFrameSpectrum::zero(121);
            let envelopes = envelopes();
            let rows = rows();
            let first = upmix(0, &[(0, 31), (1, 62)]);
            let second = upmix(0, &[(1, 0), (2, 31)]);
            for (aspx, expected) in [
                (
                    false,
                    "b9ad48fa175bb135f9fa3dd6680391d582c625a6254ee0eee07e3e43afc25997",
                ),
                (
                    true,
                    "7ec11971e57a3aa83dc58b7b9c8061653a2657af19d7b2289967b3198cd94a2b",
                ),
            ] {
                let core_oamd = dynamic_core_oamd(AjocCoreLayout::Five).expect("核心 OAMD 合法");
                let content = AjocContent {
                    core: &core,
                    core_oamd: Some(&core_oamd),
                    dry: AjocDryMatrix::dense(&rows),
                    oamd: &first,
                    iframe: true,
                    aspx: aspx.then_some(AspxCore {
                        envelopes: &envelopes,
                        settings: &M4_2_ASPX_SETTINGS,
                    }),
                    lfe: Some(&lfe),
                    links: FrameLinks::NONE,
                };
                let mut data = BitWriter::new(1024).expect("上限合法");
                write_audio_data_ajoc(&mut data, content, 0, ObjectTrim::Disabled).expect("放得下");
                let mut objects = BitWriter::new(64).expect("上限合法");
                crate::oamd::write_object_major_dyndata(
                    &mut objects,
                    &first,
                    true,
                    ObjectTrim::Disabled,
                )
                .expect("放得下");
                // 上混 OAMD 末尾依次是 LFE 的第二块（16 位）和中置对象的两块，复用位是第二块的第 2 位。
                let mut bits = data.bit_string();
                let reuse = bits.len() - objects.bit_len() - 16 + 1;
                assert_eq!(bits.get(reuse - 1..reuse + 2), Some("001"));
                bits.remove(reuse);
                let mut audio = BitWriter::new(1024).expect("上限合法");
                for bit in bits.chars() {
                    audio.write_bool(bit == '1').expect("放得下");
                }
                audio.byte_align();
                let mut substream = BitWriter::new(1024).expect("上限合法");
                substream
                    .write_bits(u64::try_from(whole_bytes(&audio)).expect("短帧"), 15)
                    .expect("放得下"); // audio_size_value，b_more_bits = 0
                substream.write_bool(false).expect("放得下");
                substream.append(&audio).expect("放得下");
                write_metadata(&mut substream).expect("放得下");
                substream.byte_align();
                let layout = Layout::Ajoc {
                    downmix: AjocDownmix::Dynamic,
                    core_layout: AjocCoreLayout::Five,
                    objects: 1,
                    independent: true,
                    lfe: true,
                    md_compat: 1,
                };
                let substreams = [
                    substream.finish().expect("放得下"),
                    presentation_substream(layout, 16).expect("放得下"),
                ];
                let raw = assemble(
                    SequenceCounter::FIRST,
                    layout,
                    &substreams,
                    1024,
                    TocRate::Unspecified,
                )
                .expect("放得下");
                let dependent = write_dynamic_ajoc_frame(
                    SequenceCounter::FIRST.next(),
                    DynamicCore {
                        spectra: &core,
                        aspx: aspx.then_some(&envelopes),
                        lfe: Some(&lfe),
                    },
                    AjocDryMatrix::dense(&rows),
                    &second,
                    1024,
                )
                .expect("放得下");
                let mut stream = crate::write_sync_frame(&raw).expect("同步帧");
                stream.extend(crate::write_sync_frame(&dependent).expect("同步帧"));
                assert_eq!(format!("{:x}", Sha256::digest(&stream)), expected);
            }
        }
    }

    #[test]
    fn ajoc_presentation_fields_end_before_byte_alignment() {
        // b_associated 结束于第 17 位。动态核心只写 b_obj_loud_corr；静态核心另写
        // b_stereo_dmx_coeff 和两个核心 b_loud_comp（ADR-0009 第 2 条）。
        for (downmix, field_bits) in [(AjocDownmix::Static, 21), (AjocDownmix::Dynamic, 18)] {
            let layout = Layout::Ajoc {
                downmix,
                core_layout: AjocCoreLayout::Five,
                objects: 15,
                independent: false,
                lfe: false,
                md_compat: 1,
            };
            let mut fields = BitWriter::new(3).unwrap();
            write_presentation_fields(&mut fields, layout).unwrap();
            assert_eq!(fields.bit_len(), field_bits, "{downmix:?}");
            assert_eq!(presentation_substream(layout, 3), Ok(hex("7c0400")));
        }
    }

    #[test]
    fn dynamic_aspx_header_stays_within_audio_data() {
        assert_eq!(
            dynamic_core_uses_aspx(&[0x40, 0], true, AjocCoreLayout::Five),
            None
        );
        assert_eq!(
            dynamic_core_uses_aspx(&[0x40, 0, 0], true, AjocCoreLayout::Five),
            Some(true)
        );
        assert_eq!(
            dynamic_core_uses_aspx(&[0x40], false, AjocCoreLayout::Five),
            Some(true)
        );
        // 有活动掩码时先跨过五位，模式在第七位。
        assert_eq!(
            dynamic_core_uses_aspx(&[0x82, 0, 0], true, AjocCoreLayout::Five),
            Some(true)
        );
        assert_eq!(
            dynamic_core_uses_aspx(&[0xc0], true, AjocCoreLayout::Five),
            Some(false)
        );
    }

    #[test]
    fn ajoc_toc_reads_short_and_extended_substream_sizes() {
        for audio_bytes in [64_u16, 1023, 1024, 4095, 4096, 8189] {
            let counter = SequenceCounter::new(1020).unwrap();
            for downmix in [AjocDownmix::Static, AjocDownmix::Dynamic] {
                let mut toc = BitWriter::new(64).unwrap();
                let layout = Layout::Ajoc {
                    downmix,
                    core_layout: AjocCoreLayout::Five,
                    objects: 15,
                    independent: false,
                    lfe: false,
                    md_compat: 1,
                };
                write_toc(
                    &mut toc,
                    counter,
                    layout,
                    &[usize::from(audio_bytes), 3],
                    TocRate::Unspecified,
                )
                .unwrap();
                let mut raw = toc.finish().unwrap();
                let audio_size = audio_bytes.checked_sub(4).unwrap(); // 两字节头和两字节 metadata
                raw.extend((audio_size << 1).to_be_bytes());
                raw.extend(std::iter::repeat_n(0, usize::from(audio_size)));
                raw.extend(hex("0020 7c0400"));
                let expected = AjocSampleInfo {
                    downmix,
                    core_layout: AjocCoreLayout::Five,
                    objects: 15,
                    independent: false,
                    aspx: false,
                    lfe: false,
                    constant_rate: false,
                    md_compat: 1,
                };
                assert_eq!(ajoc_sample_info(&raw), Some(expected));
                raw.push(0);
                assert_eq!(ajoc_sample_info(&raw), None);
            }
        }
    }

    /// 读回 16–20 个上混对象的扩展位和 `md_compat`（ADR-0018 第 2、3 条）。TOC 语法本身不限对象数：动态核心超过 20 个、
    /// 静态核心带扩展位时读回失败；把 `md_compat` 改成不能标示对象数的等级或 4 以外的保留值时同样失败。
    #[test]
    fn ajoc_toc_reads_the_upmix_extension_and_md_compat() {
        let frame = |downmix, objects, md_compat, rate| -> Option<Vec<u8>> {
            let layout = Layout::Ajoc {
                downmix,
                core_layout: AjocCoreLayout::Five,
                objects,
                independent: true,
                lfe: false,
                md_compat,
            };
            let mut toc = BitWriter::new(64).unwrap();
            write_toc(&mut toc, SequenceCounter::FIRST, layout, &[64, 3], rate).ok()?;
            let mut raw = toc.finish().unwrap();
            raw.extend((60_u16 << 1).to_be_bytes()); // audio_size_value = 60，b_more_bits = 0
            raw.extend([0; 60]);
            raw.extend(hex("0020 7c0400"));
            Some(raw)
        };
        let with_md_compat = |raw: &[u8], at: usize, level: u8| -> Vec<u8> {
            let mut raw = raw.to_vec();
            for (offset, shift) in (at..at + 3).zip([2, 1, 0]) {
                let byte = raw.get_mut(offset / 8).unwrap();
                let mask = 0x80 >> (offset % 8);
                if (level >> shift) & 1 == 1 {
                    *byte |= mask;
                } else {
                    *byte &= !mask;
                }
            }
            raw
        };
        for (rate, at) in [(TocRate::Unspecified, 25), (TocRate::Constant, 28)] {
            let constant_rate = rate == TocRate::Constant;
            for objects in 16..=20 {
                for md_compat in [3, 4, 7] {
                    let Some(raw) = frame(AjocDownmix::Dynamic, objects, md_compat, rate) else {
                        assert!(
                            objects > 17 && md_compat == 3,
                            "{objects} 个对象，等级 {md_compat}"
                        );
                        continue;
                    };
                    assert_eq!(
                        ajoc_sample_info(&raw),
                        Some(AjocSampleInfo {
                            downmix: AjocDownmix::Dynamic,
                            core_layout: AjocCoreLayout::Five,
                            objects,
                            independent: true,
                            aspx: false,
                            lfe: false,
                            constant_rate,
                            md_compat,
                        })
                    );
                }
            }
            for objects in 21..=24 {
                let raw = frame(AjocDownmix::Dynamic, objects, 7, rate).expect("TOC 语法可写");
                assert_eq!(ajoc_sample_info(&raw), None, "{objects} 个对象");
            }
            let raw = frame(AjocDownmix::Static, 16, 3, rate).expect("TOC 语法可写");
            assert_eq!(ajoc_sample_info(&raw), None);
            // 改写 md_compat 位：15 个对象可读回 1、2、3、4 和 7，16 个对象只能读回 3、4 和 7，静态核心只能读回 1。
            for (downmix, objects, readable) in [
                (AjocDownmix::Dynamic, 15, &[1, 2, 3, 4, 7][..]),
                (AjocDownmix::Dynamic, 16, &[3, 4, 7]),
                (AjocDownmix::Static, 15, &[1]),
            ] {
                let minimum = if objects > 15 { 3 } else { 1 };
                let raw = frame(downmix, objects, minimum, rate).expect("最低等级");
                for level in 0..=7 {
                    let info = ajoc_sample_info(&with_md_compat(&raw, at, level));
                    assert_eq!(
                        info.map(|info| info.md_compat),
                        readable.contains(&level).then_some(level),
                        "{downmix:?}，{objects} 个对象，等级 {level}"
                    );
                }
            }
        }
    }

    /// `variable_bits(n)` 的读法与写法互逆；累计值超过上限时立即停止，不再读其后的分组（`TS103190-1:v1.4.1:4.2.2`）。
    #[test]
    fn toc_reader_limits_variable_bits() {
        for value in [0_u64, 1, 4, 7, 8, 9, 71, 72, 600] {
            let mut w = BitWriter::new(8).unwrap();
            w.write_variable_bits(value, 3).unwrap();
            let bits = w.bit_len();
            w.byte_align();
            let data = w.finish().unwrap();
            let value = usize::try_from(value).unwrap();
            let mut reader = TocReader::new(&data);
            assert_eq!(reader.read_variable_bits(3, value), Some(value));
            assert_eq!(reader.position, bits);
            if let Some(limit) = value.checked_sub(1) {
                assert_eq!(TocReader::new(&data).read_variable_bits(3, limit), None);
            }
        }
        // 第一组为 0 且有续组时，累计值至少为 8，上限 4 在读第二组后失败；数据不足时同样失败。
        assert_eq!(
            TocReader::new(&[0b0001_0000]).read_variable_bits(3, 4),
            None
        );
        assert_eq!(
            TocReader::new(&[0b0001_0000]).read_variable_bits(3, 8),
            Some(8)
        );
        assert_eq!(
            TocReader::new(&[0b0001_0000]).read_variable_bits(3, 7),
            None
        );
        assert_eq!(
            TocReader::new(&[0b1110_0000]).read_variable_bits(3, 7),
            Some(7)
        );
        assert_eq!(
            TocReader::new(&[0b1111_0000]).read_variable_bits(3, 64),
            Some(64)
        );
        assert_eq!(TocReader::new(&[]).read_variable_bits(3, 7), None);
        assert_eq!(TocReader::new(&[0xff]).read_variable_bits(3, 1000), None);
    }

    #[test]
    fn ajoc_mux_rejects_inconsistent_substream_boundaries() {
        // ADR-0009 动态时序对照首帧的长度：audio_size = 61，两个子流分别占 65、3 字节。
        // 这里用零填充音频数据，只核对它和两份元数据的边界。
        let mut payload = hex("007a");
        payload.extend([0; 61]);
        payload.extend(hex("0020 7c0400"));
        let edit = crate::EditWindow {
            delay: 0,
            samples: 2048,
        };
        for downmix in [AjocDownmix::Static, AjocDownmix::Dynamic] {
            let layout = Layout::Ajoc {
                downmix,
                core_layout: AjocCoreLayout::Five,
                objects: 1,
                independent: true,
                lfe: false,
                md_compat: 1,
            };
            let frame = |counter, sizes: [usize; 2], payload: &[u8]| {
                let mut w = BitWriter::new(128).unwrap();
                write_toc(&mut w, counter, layout, &sizes, TocRate::Unspecified).unwrap();
                w.write_bytes(payload).unwrap();
                w.finish().unwrap()
            };
            let valid = frame(SequenceCounter::FIRST, [65, 3], &payload);
            assert!(
                crate::write_ajoc_mp4(
                    &[&valid],
                    edit,
                    downmix,
                    1,
                    false,
                    crate::RateControl::Fixed
                )
                .is_ok()
            );
            let reject = |sizes, data: &[u8]| {
                let invalid = frame(SequenceCounter::FIRST.next(), sizes, data);
                assert_eq!(
                    crate::write_ajoc_mp4(
                        &[&valid, &invalid],
                        edit,
                        downmix,
                        1,
                        false,
                        crate::RateControl::Fixed
                    )
                    .map(|_| ()),
                    Err(Error::InvalidObjectToc { index: 1 }),
                    "{downmix:?}, {sizes:?}"
                );
            };
            // 依次切入音频数据、音频 metadata 和 presentation；三种情况下总长度都正确。
            for sizes in [[62, 6], [64, 4], [66, 2]] {
                reject(sizes, &payload);
            }
            let mut invalid = payload.clone();
            *invalid.get_mut(1).unwrap() = 0x80; // audio_size 声明 64 字节，头后只有 63 字节
            reject([65, 3], &invalid);
            let mut invalid = payload.clone();
            *invalid.get_mut(65).unwrap() |= 0x80; // 声明有额外的 presentation 数据
            reject([65, 3], &invalid);

            let mut extended = payload.clone();
            *extended.get_mut(1).unwrap() |= 1; // b_more_bits
            extended.insert(2, 0); // variable_bits(7) = 0，audio_size 仍为 61
            let valid = frame(SequenceCounter::FIRST, [66, 3], &extended);
            assert!(
                crate::write_ajoc_mp4(&[valid], edit, downmix, 1, false, crate::RateControl::Fixed)
                    .is_ok()
            );
            *extended.get_mut(2).unwrap() = 2; // 高位取 1，超出 8192 字节上限
            reject([66, 3], &extended);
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
