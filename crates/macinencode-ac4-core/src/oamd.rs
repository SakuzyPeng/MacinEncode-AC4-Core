//! 直接对象的 OAMD 子流（`TS103190-2:v1.3.1:6.2.2.4`、`TS103190-2:v1.3.1:6.2.8`），取值见 ADR-0004 第 4–6 条。
//!
//! 每帧都写公共数据和定时数据，动态数据为 `oamd_dyndata_multi`。对象属性只有增益和标准精度的绝对位置。
//! 每个块写出全部属性。帧首立即建立全部对象状态时写 `b_oamd_ndot = 1`，各对象第 0 块省去复用和差分标志
//! （`TS103190-2:v1.3.1:6.2.8.4`、`TS103190-2:v1.3.1:6.2.8.5`）。
//!
//! 本模块只描述并写出一帧的块，不决定块放在哪里。输入时间线到块的映射见 ADR-0004 第 6 条。

use crate::bits::BitWriter;
use crate::error::{Error, Result};

/// 每份定时数据最多的更新块数：`num_obj_info_blocks` 占 3 位（`TS103190-2:v1.3.1:6.2.8.2`）。
pub const MAX_OAMD_BLOCKS: usize = 7;

/// `sample_offset` 的最大值，即 5 位的 `oa_sample_offset`（`TS103190-2:v1.3.1:6.3.9.3.5`）。
pub const MAX_SAMPLE_OFFSET: u8 = 31;

/// `block_offset_factor` 的最大值，字段占 6 位（`TS103190-2:v1.3.1:6.2.8.2`）。
pub const MAX_BLOCK_OFFSET_FACTOR: u8 = 63;

/// `ramp_duration` 的最大值（`TS103190-2:v1.3.1:6.3.9.3.8`）。
pub const MAX_RAMP_DURATION: u16 = 2047;

/// 更新块的帧内采样为 `sample_offset + 32 × block_offset_factor`（`TS103190-2:v1.3.1:5.9.2`）。
pub const BLOCK_OFFSET_UNIT: u16 = 32;

/// 对象增益（`TS103190-2:v1.3.1:6.3.9.7`，表 100–102）。
///
/// 0 dB 只能用缺省基本信息表示，`object_gain_value` 覆盖 +15…+1 dB 和 −1…−49 dB，静音用 `object_gain_code = 0b10`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ObjectGain(GainCode);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GainCode {
    Unity,
    Decibels(i8),
    Silent,
}

impl ObjectGain {
    /// 0 dB。
    pub const UNITY: Self = Self(GainCode::Unity);

    /// 静音（−∞ dB）。
    pub const SILENT: Self = Self(GainCode::Silent);

    /// 整数 dB 增益，范围 −49 到 +15。
    ///
    /// # Errors
    ///
    /// 超出范围时返回 [`Error::OamdFieldOutOfRange`]。
    pub const fn from_db(db: i8) -> Result<Self> {
        match db {
            0 => Ok(Self::UNITY),
            -49..=15 => Ok(Self(GainCode::Decibels(db))),
            _ => Err(Error::OamdFieldOutOfRange {
                field: "object_gain",
                value: db as i64,
            }),
        }
    }

    /// 增益的 dB 值，静音时为 `None`。
    #[must_use]
    pub const fn db(self) -> Option<i8> {
        match self.0 {
            GainCode::Unity => Some(0),
            GainCode::Decibels(db) => Some(db),
            GainCode::Silent => None,
        }
    }

    /// 渲染器使用的线性倍率 `10^(object_gain / 20)`（`TS103448:v1.1.1:5.4`），静音为 0。
    #[must_use]
    pub fn linear(self) -> f64 {
        match self.0 {
            GainCode::Unity => 1.0,
            GainCode::Decibels(db) => libm::pow(10.0, f64::from(db) / 20.0),
            GainCode::Silent => 0.0,
        }
    }
}

/// 标准精度的 AC-4 房间坐标（`TS103190-2:v1.3.1:6.3.9.8.4.5`–`TS103190-2:v1.3.1:6.3.9.8.4.8`）。
///
/// 坐标值为 `X = x / 62`、`Y = y / 62`、`Z = z / 15`。原点在房间左前角、主屏幕高度，X 向右、Y 向后。
/// `z = 0` 时写 `pos3D_Z_sign = 1`，这是工程选择，与 ADR-0004 手工样本相同。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ObjectPosition {
    x: u8,
    y: u8,
    z: i8,
}

impl ObjectPosition {
    /// X、Y 的码值上限：`pos3D_X`、`pos3D_Y` 在 62 处截断。
    pub const MAX_XY: u8 = 62;

    /// Z 码值的绝对值上限：`pos3D_Z` 在 15 处截断。
    pub const MAX_Z: u8 = 15;

    /// 按码值构造位置。
    ///
    /// # Errors
    ///
    /// `x`、`y` 超过 62 或 `|z|` 超过 15 时返回 [`Error::OamdFieldOutOfRange`]。
    pub const fn new(x: u8, y: u8, z: i8) -> Result<Self> {
        if x > Self::MAX_XY {
            return Err(Error::OamdFieldOutOfRange {
                field: "pos3D_X",
                value: x as i64,
            });
        }
        if y > Self::MAX_XY {
            return Err(Error::OamdFieldOutOfRange {
                field: "pos3D_Y",
                value: y as i64,
            });
        }
        if z.unsigned_abs() > Self::MAX_Z {
            return Err(Error::OamdFieldOutOfRange {
                field: "pos3D_Z",
                value: z as i64,
            });
        }
        Ok(Self { x, y, z })
    }

    /// `pos3D_X`。
    #[must_use]
    pub const fn x(self) -> u8 {
        self.x
    }

    /// `pos3D_Y`。
    #[must_use]
    pub const fn y(self) -> u8 {
        self.y
    }

    /// 带符号的 `pos3D_Z`。
    #[must_use]
    pub const fn z(self) -> i8 {
        self.z
    }
}

/// 一个对象在一个更新块中的属性。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ObjectProperties {
    /// 对象增益。
    pub gain: ObjectGain,
    /// 绝对位置。
    pub position: ObjectPosition,
}

/// 一个更新块：生效位置、过渡时长和组内每个对象的目标属性。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OamdBlock {
    block_offset_factor: u8,
    ramp_duration: u16,
    objects: Vec<ObjectProperties>,
}

impl OamdBlock {
    /// 构造更新块。`objects` 按对象本体在音频子流中出现的顺序排列（`TS103190-2:v1.3.1:6.3.9.5`）。
    ///
    /// # Errors
    ///
    /// - `block_offset_factor` 超过 63 或 `ramp_duration` 超过 2047：[`Error::OamdFieldOutOfRange`]。
    /// - `objects` 为空：[`Error::OamdObjectCountMismatch`]。
    pub fn new(
        block_offset_factor: u8,
        ramp_duration: u16,
        objects: Vec<ObjectProperties>,
    ) -> Result<Self> {
        if block_offset_factor > MAX_BLOCK_OFFSET_FACTOR {
            return Err(Error::OamdFieldOutOfRange {
                field: "block_offset_factor",
                value: i64::from(block_offset_factor),
            });
        }
        if ramp_duration > MAX_RAMP_DURATION {
            return Err(Error::OamdFieldOutOfRange {
                field: "ramp_duration",
                value: i64::from(ramp_duration),
            });
        }
        if objects.is_empty() {
            return Err(Error::OamdObjectCountMismatch {
                block: 0,
                expected: 1,
                found: 0,
            });
        }
        Ok(Self {
            block_offset_factor,
            ramp_duration,
            objects,
        })
    }

    /// `block_offset_factor`。
    #[must_use]
    pub const fn block_offset_factor(&self) -> u8 {
        self.block_offset_factor
    }

    /// `ramp_duration`。
    #[must_use]
    pub const fn ramp_duration(&self) -> u16 {
        self.ramp_duration
    }

    /// 各对象的目标属性。
    #[must_use]
    pub fn objects(&self) -> &[ObjectProperties] {
        &self.objects
    }
}

/// 一帧的 OAMD：共用的 `sample_offset` 和 1–7 个更新块。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OamdFrame {
    sample_offset: u8,
    blocks: Vec<OamdBlock>,
}

impl OamdFrame {
    /// 构造一帧的 OAMD。直接对象每帧都发送至少一块，满足 I 帧的块数要求（`TS103190-2:v1.3.1:6.3.9.3.6`）。
    /// 渲染器按块的顺序逐个等待生效采样（`TS103448:v1.1.1:5.5`），所以偏移因子须严格递增。
    ///
    /// # Errors
    ///
    /// - `sample_offset` 超过 31 或块数不在 1–7 内：[`Error::OamdFieldOutOfRange`]。
    /// - 偏移因子没有严格递增：[`Error::OamdBlocksOutOfOrder`]。
    /// - 各块的对象数不同：[`Error::OamdObjectCountMismatch`]。
    pub fn new(sample_offset: u8, blocks: Vec<OamdBlock>) -> Result<Self> {
        if sample_offset > MAX_SAMPLE_OFFSET {
            return Err(Error::OamdFieldOutOfRange {
                field: "sample_offset",
                value: i64::from(sample_offset),
            });
        }
        if blocks.is_empty() || blocks.len() > MAX_OAMD_BLOCKS {
            return Err(Error::OamdFieldOutOfRange {
                field: "num_obj_info_blocks",
                value: i64::try_from(blocks.len()).unwrap_or(i64::MAX),
            });
        }
        let mut previous: Option<u8> = None;
        let mut expected = None;
        for (index, block) in blocks.iter().enumerate() {
            if previous.is_some_and(|factor| factor >= block.block_offset_factor) {
                return Err(Error::OamdBlocksOutOfOrder { block: index });
            }
            previous = Some(block.block_offset_factor);
            let found = block.objects.len();
            match expected {
                None => expected = Some(found),
                Some(expected) if expected != found => {
                    return Err(Error::OamdObjectCountMismatch {
                        block: index,
                        expected,
                        found,
                    });
                }
                Some(_) => {}
            }
        }
        Ok(Self {
            sample_offset,
            blocks,
        })
    }

    /// 全帧共用的 `sample_offset`。
    #[must_use]
    pub const fn sample_offset(&self) -> u8 {
        self.sample_offset
    }

    /// 更新块。
    #[must_use]
    pub fn blocks(&self) -> &[OamdBlock] {
        &self.blocks
    }

    /// 在第一个采样立即建立全部对象的增益和位置，可作为无前序元数据的起播点（ADR-0004 第 6 条）。
    #[must_use]
    pub fn is_independent(&self) -> bool {
        self.sample_offset == 0
            && self
                .blocks
                .first()
                .is_some_and(|first| first.block_offset_factor == 0 && first.ramp_duration == 0)
    }

    /// 各块在帧内的生效采样 `sample_offset + 32 × block_offset_factor`（`TS103190-2:v1.3.1:5.9.2`），不超过 2047。
    pub fn block_samples(&self) -> impl Iterator<Item = u16> + '_ {
        self.blocks.iter().map(|block| {
            u16::from(block.block_offset_factor)
                .saturating_mul(BLOCK_OFFSET_UNIT)
                .saturating_add(u16::from(self.sample_offset))
        })
    }

    /// 每块的对象数。
    #[must_use]
    pub fn objects(&self) -> usize {
        self.blocks.first().map_or(0, |block| block.objects.len())
    }
}

/// 写出 `oamd_substream`，结尾已字节对齐。
pub(crate) fn write_oamd_substream(frame: &OamdFrame, limit_bytes: usize) -> Result<Vec<u8>> {
    let mut w = BitWriter::new(limit_bytes)?;
    w.write_bool(true)?; // b_oamd_common_data_present
    write_oamd_common_data(&mut w)?;
    w.write_bool(true)?; // b_oamd_timing_present
    write_timing_data(&mut w, frame)?;
    // oamd_dyndata_multi()：b_alternative = 0 时才出现。b_oamd_ndot 由本帧 OAMD 自身决定。
    write_object_major_dyndata(&mut w, frame, frame.is_independent(), ObjectTrim::Default)?;
    w.byte_align();
    w.finish()
}

/// `oamd_common_data()`（`TS103190-2:v1.3.1:6.2.8.1`、`TS103190-2:v1.3.1:6.3.9.2`），取值见 ADR-0004 第 4 条。
/// 直接对象写在 OAMD 子流中，A-JOC 写在 `ac4_substream_info_ajoc` 中。
pub(crate) fn write_oamd_common_data(w: &mut BitWriter) -> Result<()> {
    w.write_bool(true)?; // b_default_screen_size_ratio
    w.write_bool(false)?; // b_bed_object_chan_distribute
    w.write_bool(false) // b_additional_data
}

/// 每个对象块传给渲染器的 trim 策略（TS103190-2:v1.3.1:6.2.8.10）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ObjectTrim {
    Default,
    Disabled,
}

/// 一份 A-JOC OAMD 在本帧的写法（ADR-0012 第 5 条）。
#[cfg(feature = "ajoc-tables")]
#[cfg_attr(
    not(any(test, feature = "spec-tables")),
    expect(
        dead_code,
        reason = "复用写法只由编码器和测试构造，编码器还需要 spec-tables"
    )
)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OamdCoding<'a> {
    /// 写出全部块，复用标志都写 0（ADR-0004 第 5 条）。
    Explicit,
    /// 写出全部块。复用标志可写、且整组属性与同一对象上一个有效块相同时写 1：帧内首块与 `previous` 比较，其余块与
    /// 本帧上一块比较（`TS103190-2:v1.3.1:6.3.9.6.4`、`TS103190-2:v1.3.1:6.3.9.6.6`）。`previous` 按 OAMD 的对象顺序
    /// 给出各全带对象此前最后一块的属性；为 `None` 时首块不复用。非动态的 LFE 每块都写缺省基本信息，复用规则相同。
    Reuse {
        previous: Option<&'a [ObjectProperties]>,
    },
    /// 不写更新块：`num_obj_info_blocks = 0`，只用于依赖帧（`TS103190-2:v1.3.1:6.3.9.3.6`）。
    Omitted,
}

/// 写出 A-JOC 一份 OAMD 的 `oamd_timing_data`。省去全部块时写最短的 `sample_offset = 0` 和
/// `num_obj_info_blocks = 0`，否则同 [`write_timing_data`]。
#[cfg(feature = "ajoc-tables")]
pub(crate) fn write_coded_timing_data(
    w: &mut BitWriter,
    frame: &OamdFrame,
    coding: OamdCoding<'_>,
) -> Result<()> {
    if coding == OamdCoding::Omitted {
        w.write_bits(0b0, 1)?; // oa_sample_offset_type：sample_offset = 0
        return w.write_bits(0, 3); // num_obj_info_blocks
    }
    write_timing_data(w, frame)
}

/// A-JOC 的 `oamd_dyndata_single`（`b_alternative = 0`）：同 [`write_object_major_dyndata`]，复用标志按 `coding` 写出。
/// 省去全部块时没有位。
#[cfg(feature = "ajoc-tables")]
pub(crate) fn write_coded_object_major_dyndata(
    w: &mut BitWriter,
    frame: &OamdFrame,
    independent: bool,
    trim: ObjectTrim,
    coding: OamdCoding<'_>,
) -> Result<()> {
    let previous = match coding {
        OamdCoding::Explicit => None,
        OamdCoding::Reuse { previous } => Some(previous),
        OamdCoding::Omitted => return Ok(()),
    };
    if let Some(Some(previous)) = previous
        && previous.len() != frame.objects()
    {
        return Err(Error::OamdObjectCountMismatch {
            block: 0,
            expected: frame.objects(),
            found: previous.len(),
        });
    }
    for object in 0..frame.objects() {
        let mut before = previous.and_then(|previous| previous?.get(object).copied());
        for (index, block) in frame.blocks.iter().enumerate() {
            let properties = *block
                .objects
                .get(object)
                .ok_or(Error::OamdObjectCountMismatch {
                    block: index,
                    expected: frame.objects(),
                    found: block.objects.len(),
                })?;
            let no_delta = independent && index == 0;
            let reuse = match before {
                Some(before) if previous.is_some() && !no_delta => BlockReuse {
                    basic: before.gain == properties.gain,
                    render: before.position == properties.position,
                },
                _ => BlockReuse::NONE,
            };
            write_reused_object_info_block(w, properties, no_delta, reuse, trim)?;
            before = Some(properties);
        }
    }
    Ok(())
}

/// 逐个对象写出它在各块的属性：直接对象的 `oamd_dyndata_multi` 与 A-JOC 的 `oamd_dyndata_single` 在 `b_alternative = 0`
/// 时相同（`TS103190-2:v1.3.1:6.2.8.3`、`TS103190-2:v1.3.1:6.2.8.4`）。第 0 块在 `independent` 时省去复用和差分标志，
/// 即 `b_no_delta = b_iframe && b == 0`，`independent` 分别取 `b_oamd_ndot` 和 `b_audio_ndot`。
/// A-JOC 动态核心的两份 OAMD 共用 `b_audio_ndot`，所以由调用方给出，而不是由 `frame` 自身推断。
pub(crate) fn write_object_major_dyndata(
    w: &mut BitWriter,
    frame: &OamdFrame,
    independent: bool,
    trim: ObjectTrim,
) -> Result<()> {
    for object in 0..frame.objects() {
        for (index, block) in frame.blocks.iter().enumerate() {
            let properties = block
                .objects
                .get(object)
                .ok_or(Error::OamdObjectCountMismatch {
                    block: index,
                    expected: frame.objects(),
                    found: block.objects.len(),
                })?;
            write_object_info_block(w, *properties, independent && index == 0, trim)?;
        }
    }
    Ok(())
}

/// `oamd_timing_data`（`TS103190-2:v1.3.1:6.2.8.2`）。
pub(super) fn write_timing_data(w: &mut BitWriter, frame: &OamdFrame) -> Result<()> {
    // oa_sample_offset_type 与 oa_sample_offset_code 取最短的写法（表 92、93）。
    match frame.sample_offset {
        0 => w.write_bits(0b0, 1)?,
        16 => {
            w.write_bits(0b10, 2)?;
            w.write_bits(0b0, 1)?;
        }
        8 => {
            w.write_bits(0b10, 2)?;
            w.write_bits(0b10, 2)?;
        }
        24 => {
            w.write_bits(0b10, 2)?;
            w.write_bits(0b11, 2)?;
        }
        offset => {
            w.write_bits(0b11, 2)?;
            w.write_bits(u64::from(offset), 5)?;
        }
    }
    let count = u64::try_from(frame.blocks.len()).map_err(|_| Error::OamdFieldOutOfRange {
        field: "num_obj_info_blocks",
        value: i64::MAX,
    })?;
    w.write_bits(count, 3)?; // num_obj_info_blocks
    for block in &frame.blocks {
        w.write_bits(u64::from(block.block_offset_factor), 6)?;
        write_ramp_duration(w, block.ramp_duration)?;
    }
    Ok(())
}

/// `ramp_duration_code` 及其后的显式时长（表 94）。
///
/// 表 95 按 ADR-0003 第 10 条属于规范派生表，不编入源码；11 位显式值能表示 0–2047 的全部时长。
fn write_ramp_duration(w: &mut BitWriter, ramp_duration: u16) -> Result<()> {
    match ramp_duration {
        0 => w.write_bits(0b00, 2),
        512 => w.write_bits(0b01, 2),
        1536 => w.write_bits(0b10, 2),
        samples => {
            w.write_bits(0b11, 2)?;
            w.write_bool(false)?; // b_use_ramp_table
            w.write_bits(u64::from(samples), 11)
        }
    }
}

/// 一个更新块对同一对象上一块的复用（`TS103190-2:v1.3.1:6.3.9.6.4`、`TS103190-2:v1.3.1:6.3.9.6.6`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct BlockReuse {
    /// `b_basic_info_reuse`：沿用上一块的增益和优先级。
    pub(crate) basic: bool,
    /// `b_render_info_reuse`：沿用上一块的位置、区域和其他渲染属性。
    pub(crate) render: bool,
}

impl BlockReuse {
    /// 两组属性都写出，复用标志写 0（ADR-0004 第 5 条）。
    pub(crate) const NONE: Self = Self {
        basic: false,
        render: false,
    };
}

/// `object_info_block(b_no_delta, b_dynamic_object = 1)`（`TS103190-2:v1.3.1:6.2.8.5`），两组属性都写出。
pub(super) fn write_object_info_block(
    w: &mut BitWriter,
    properties: ObjectProperties,
    no_delta: bool,
    trim: ObjectTrim,
) -> Result<()> {
    write_reused_object_info_block(w, properties, no_delta, BlockReuse::NONE, trim)
}

/// `object_info_block(b_no_delta, b_dynamic_object = 1)`。`no_delta` 时没有复用标志，`reuse` 不起作用。
/// 复用的一组不写属性；渲染信息不复用时写 `b_render_info_partial_reuse = 0` 和全部渲染属性。
pub(crate) fn write_reused_object_info_block(
    w: &mut BitWriter,
    properties: ObjectProperties,
    no_delta: bool,
    reuse: BlockReuse,
    trim: ObjectTrim,
) -> Result<()> {
    let reuse = if no_delta { BlockReuse::NONE } else { reuse };
    w.write_bool(false)?; // b_object_not_active
    if !no_delta {
        w.write_bool(reuse.basic)?; // b_basic_info_reuse
    }
    if !reuse.basic {
        write_object_basic_info(w, properties.gain)?;
    }
    if !no_delta {
        w.write_bool(reuse.render)?; // b_render_info_reuse
        if !reuse.render {
            w.write_bool(false)?; // b_render_info_partial_reuse
        }
    }
    if !reuse.render {
        write_object_render_info(w, properties.position, no_delta)?;
    }
    write_add_table_data(w, trim)
}

/// 非动态的 LFE 对象在一份 OAMD 各块中的 `object_info_block(b_no_delta, b_dynamic_object = 0)`。
/// A-JOC 动态核心与上混的 OAMD 都把 LFE 排在对象 0，所以它的各块写在全带对象之前
/// （`TS103190-2:v1.3.1:6.2.3.4`、`TS103190-2:v1.3.1:6.2.8.3`，ADR-0010 第 2 条）。
/// LFE 固定活动、增益 0 dB，没有渲染信息；`independent` 时第 0 块省去 `b_basic_info_reuse`。其余块在
/// [`OamdCoding::Reuse`] 下复用上一块的缺省基本信息（首块须有前帧参照），否则写 0。省去全部块时没有位。
#[cfg(feature = "ajoc-tables")]
pub(crate) fn write_lfe_dyndata(
    w: &mut BitWriter,
    frame: &OamdFrame,
    independent: bool,
    trim: ObjectTrim,
    coding: OamdCoding<'_>,
) -> Result<()> {
    let blocks = match coding {
        OamdCoding::Omitted => 0,
        OamdCoding::Explicit | OamdCoding::Reuse { .. } => frame.blocks.len(),
    };
    for index in 0..blocks {
        w.write_bool(false)?; // b_object_not_active
        let no_delta = independent && index == 0;
        let reuse = match coding {
            OamdCoding::Reuse { previous } => !no_delta && (index > 0 || previous.is_some()),
            OamdCoding::Explicit | OamdCoding::Omitted => false,
        };
        if !no_delta {
            w.write_bool(reuse)?; // b_basic_info_reuse
        }
        if !reuse {
            w.write_bool(true)?; // object_basic_info()：b_default_basic_info_md，0 dB
        }
        // b_dynamic_object = 0：object_render_info_status = DEFAULT，不写渲染信息（TS103190-2:v1.3.1:6.2.8.5）。
        write_add_table_data(w, trim)?;
    }
    Ok(())
}

/// 一份 OAMD 写出后的跨帧参照（ADR-0012 第 5 条）：各全带对象最后一个有效块的属性，以及这一块的斜坡走完的采样。
#[cfg(all(feature = "spec-tables", feature = "ajoc-tables"))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OamdHistory {
    /// 最近一次实际发送更新块的帧号。
    last_update_frame: u64,
    objects: Vec<ObjectProperties>,
    /// 最后一块在第 `k` 帧的帧内采样 `u` 生效、过渡时长 `R` 时为 `k × 2048 + u + R`。帧原点 `Δ` 对各帧相同，
    /// 比较时可略去。`R + 1` 步和 `R` 步两种约定都在此或之前到达目标（ADR-0004 第 6 条）。
    settled: u64,
}

#[cfg(all(feature = "spec-tables", feature = "ajoc-tables"))]
impl OamdHistory {
    /// 第 `k` 帧写出 `frame` 的全部块之后的参照。
    pub(crate) fn after(frame: &OamdFrame, k: u64) -> Self {
        let last = frame.blocks.last().expect("每帧至少一块");
        let sample = frame.block_samples().last().expect("每帧至少一块");
        Self {
            last_update_frame: k,
            objects: last.objects.clone(),
            settled: frame_start(k)
                .saturating_add(u64::from(sample))
                .saturating_add(u64::from(last.ramp_duration)),
        }
    }

    /// 各全带对象最后一个有效块的属性，按 OAMD 的对象顺序。
    pub(crate) fn objects(&self) -> &[ObjectProperties] {
        &self.objects
    }

    /// 第 `k` 帧省去全部块后，每个对象的时序、增益和位置轨迹都不变：本帧只有一块，在帧首以 `R = 0` 生效，
    /// 各对象属性与参照相同，且参照块的斜坡已在帧首或之前走完。
    /// 每份 OAMD 最多连续五帧不发更新块，按 DRP 显式对象模式的实解结果选择（ADR-0012 第 5 条）。
    pub(crate) fn can_omit(&self, frame: &OamdFrame, k: u64) -> bool {
        let [block] = frame.blocks.as_slice() else {
            return false;
        };
        const MAX_OMITTED_FRAMES: u64 = 5;
        k.saturating_sub(self.last_update_frame) <= MAX_OMITTED_FRAMES
            && frame.is_independent()
            && block.objects == self.objects
            && self.settled <= frame_start(k)
    }
}

/// 第 `k` 帧帧首的采样坐标 `k × 2048`，略去帧原点。
#[cfg(all(feature = "spec-tables", feature = "ajoc-tables"))]
fn frame_start(k: u64) -> u64 {
    k.saturating_mul(u64::from(crate::frame::FRAME_LENGTH))
}

/// `b_add_table_data` 及其后的附加表数据（`TS103190-2:v1.3.1:6.2.8.5`、`TS103190-2:v1.3.1:6.2.8.10`）。
/// 关闭 trim 时写 1 字节：`b_obj_trim_disable = 1`，动态对象的 `b_ext_prec_pos`、`b_headphone` 和补位均为 0。
/// 非动态对象没有 `b_ext_prec_pos`，同一字节 `0x80` 仍表示关闭 trim、不写耳机信息。
fn write_add_table_data(w: &mut BitWriter, trim: ObjectTrim) -> Result<()> {
    let disable = trim == ObjectTrim::Disabled;
    w.write_bool(disable)?; // b_add_table_data
    if disable {
        w.write_bits(0, 4)?; // add_table_data_size_minus1：1 字节
        w.write_bits(0x80, 8)?; // add_per_object_md()
    }
    Ok(())
}

/// `object_basic_info`（`TS103190-2:v1.3.1:6.2.8.6`），优先级取缺省值。
fn write_object_basic_info(w: &mut BitWriter, gain: ObjectGain) -> Result<()> {
    match gain.0 {
        GainCode::Unity => w.write_bool(true), // b_default_basic_info_md
        GainCode::Decibels(db) => {
            w.write_bool(false)?; // b_default_basic_info_md
            w.write_bits(0b0, 1)?; // basic_info_md：非缺省增益、缺省优先级
            w.write_bits(0b0, 1)?; // object_gain_code：由 object_gain_value 给出
            // 表 102：0…14 表示 15 − v dB，15…63 表示 14 − v dB。
            let base: i16 = if db > 0 { 15 } else { 14 };
            let value = base
                .checked_sub(i16::from(db))
                .and_then(|value| u64::try_from(value).ok())
                .ok_or(Error::OamdFieldOutOfRange {
                    field: "object_gain",
                    value: i64::from(db),
                })?;
            w.write_bits(value, 6)
        }
        GainCode::Silent => {
            w.write_bool(false)?; // b_default_basic_info_md
            w.write_bits(0b0, 1)?; // basic_info_md
            w.write_bits(0b10, 2) // object_gain_code：−∞
        }
    }
}

/// `object_render_info(ALL_NEW, b_no_delta)`（`TS103190-2:v1.3.1:6.2.8.7`）：位置之外的属性组写缺省。
fn write_object_render_info(
    w: &mut BitWriter,
    position: ObjectPosition,
    no_delta: bool,
) -> Result<()> {
    // ALL_NEW 时三个属性组都出现，没有掩码位。
    if !no_delta {
        w.write_bool(false)?; // b_diff_pos_coding
    }
    w.write_bits(u64::from(position.x), 6)?; // pos3D_X
    w.write_bits(u64::from(position.y), 6)?; // pos3D_Y
    w.write_bool(position.z >= 0)?; // pos3D_Z_sign
    w.write_bits(u64::from(position.z.unsigned_abs()), 4)?; // pos3D_Z
    w.write_bool(true)?; // b_grouped_zone_defaults
    w.write_bool(true)?; // b_grouped_other_defaults
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::frame::tests::hex;

    pub(crate) fn at(x: u8, y: u8, z: i8) -> ObjectPosition {
        ObjectPosition::new(x, y, z).expect("码值在范围内")
    }

    pub(crate) fn props(gain: ObjectGain, position: ObjectPosition) -> ObjectProperties {
        ObjectProperties { gain, position }
    }

    fn bits_of(write: impl FnOnce(&mut BitWriter) -> Result<()>) -> String {
        let mut w = BitWriter::new(64).expect("上限合法");
        write(&mut w).expect("应能写出");
        w.bit_string()
    }

    fn concat(parts: &[&str]) -> String {
        parts.concat()
    }

    #[test]
    fn per_object_trim_override_is_one_byte_in_every_block() {
        let rear = props(ObjectGain::UNITY, at(62, 31, 0));
        for no_delta in [true, false] {
            let legacy =
                bits_of(|w| write_object_info_block(w, rear, no_delta, ObjectTrim::Default));
            let disabled =
                bits_of(|w| write_object_info_block(w, rear, no_delta, ObjectTrim::Disabled));
            let prefix = legacy.strip_suffix('0').expect("历史写法不带附表");
            assert_eq!(disabled, format!("{prefix}1000010000000"));
        }
    }

    #[test]
    fn gain_codes_follow_tables_100_to_102() {
        let gain = |db| ObjectGain::from_db(db).expect("范围内");
        assert_eq!(
            bits_of(|w| write_object_basic_info(w, ObjectGain::UNITY)),
            "1"
        );
        assert_eq!(
            bits_of(|w| write_object_basic_info(w, ObjectGain::SILENT)),
            "0010"
        );
        // +15 dB → 0，+1 dB → 14，−1 dB → 15，−49 dB → 63。
        assert_eq!(
            bits_of(|w| write_object_basic_info(w, gain(15))),
            "000000000"
        );
        assert_eq!(
            bits_of(|w| write_object_basic_info(w, gain(1))),
            "000001110"
        );
        assert_eq!(
            bits_of(|w| write_object_basic_info(w, gain(-1))),
            "000001111"
        );
        assert_eq!(
            bits_of(|w| write_object_basic_info(w, gain(-49))),
            "000111111"
        );
        assert_eq!(gain(0), ObjectGain::UNITY);
        assert_eq!(
            ObjectGain::from_db(16),
            Err(Error::OamdFieldOutOfRange {
                field: "object_gain",
                value: 16
            })
        );
        assert!(ObjectGain::from_db(-50).is_err());
    }

    #[test]
    fn gain_converts_to_the_renderer_factor() {
        assert_eq!(ObjectGain::UNITY.linear(), 1.0);
        assert_eq!(ObjectGain::SILENT.linear(), 0.0);
        let minus_twenty = ObjectGain::from_db(-20).expect("范围内");
        assert!((minus_twenty.linear() - 0.1).abs() < 1e-15);
        assert_eq!(minus_twenty.db(), Some(-20));
        assert_eq!(ObjectGain::SILENT.db(), None);
    }

    #[test]
    fn positions_are_absolute_standard_precision() {
        // 第 0 块：6 + 6 + 1 + 4 位坐标，再接两组缺省。
        assert_eq!(
            bits_of(|w| write_object_render_info(w, at(15, 0, 0), true)),
            concat(&["001111", "000000", "1", "0000", "11"])
        );
        // 其后的块先写 b_diff_pos_coding = 0；Z 为负时符号位为 0。
        assert_eq!(
            bits_of(|w| write_object_render_info(w, at(62, 31, -15), false)),
            concat(&["0", "111110", "011111", "0", "1111", "11"])
        );
        assert!(ObjectPosition::new(63, 0, 0).is_err());
        assert!(ObjectPosition::new(0, 63, 0).is_err());
        assert!(ObjectPosition::new(0, 0, 16).is_err());
        assert!(ObjectPosition::new(0, 0, -16).is_err());
    }

    #[test]
    fn sample_offsets_and_ramp_durations_use_the_shortest_codes() {
        let frame = |offset, ramp| {
            let block = OamdBlock::new(0, ramp, vec![props(ObjectGain::UNITY, at(0, 0, 0))])
                .expect("块合法");
            OamdFrame::new(offset, vec![block]).expect("帧合法")
        };
        // 每项依次是 sample_offset 的写法、块数 001、偏移因子 000000 和时长。
        let cases = [
            (0, 0, concat(&["0", "001", "000000", "00"])),
            (16, 512, concat(&["10", "0", "001", "000000", "01"])),
            (8, 1536, concat(&["10", "10", "001", "000000", "10"])),
            (
                24,
                3,
                concat(&["10", "11", "001", "000000", "11", "0", "00000000011"]),
            ),
            (
                1,
                2047,
                concat(&["11", "00001", "001", "000000", "11", "0", "11111111111"]),
            ),
            (
                31,
                32,
                concat(&["11", "11111", "001", "000000", "11", "0", "00000100000"]),
            ),
        ];
        for (offset, ramp, expected) in cases {
            assert_eq!(
                bits_of(|w| write_timing_data(w, &frame(offset, ramp))),
                expected,
                "sample_offset {offset}，ramp_duration {ramp}"
            );
        }
    }

    /// 字节取自测试外按语法表独立编写的 Python 位级原型，原型同时复现了 ADR-0003 的单声道正例。
    #[test]
    fn single_object_substream_matches_the_prototype() {
        // 公共数据 4 位、定时 13 位、第 0 块 22 位，共 39 位，补齐到 5 字节。
        let block =
            OamdBlock::new(0, 0, vec![props(ObjectGain::UNITY, at(15, 0, 0))]).expect("块合法");
        let frame = OamdFrame::new(0, vec![block]).expect("帧合法");
        assert_eq!(
            write_oamd_substream(&frame, 16).expect("应能写出"),
            hex("c8 80 27 81 0c")
        );
    }

    #[test]
    fn dynamic_data_is_object_major_and_only_block_zero_skips_delta_flags() {
        let first = props(ObjectGain::UNITY, at(0, 0, 0));
        let second = props(ObjectGain::SILENT, at(62, 0, 0));
        let blocks = vec![
            OamdBlock::new(0, 0, vec![first, second]).expect("块合法"),
            OamdBlock::new(16, 512, vec![second, first]).expect("块合法"),
        ];
        let frame = OamdFrame::new(0, blocks).expect("帧合法");
        let bytes = write_oamd_substream(&frame, 32).expect("应能写出");
        assert_eq!(
            bytes,
            hex("c9 00 20 a0 01 0c 10 f8 08 61 7c 04 31 00 01 0c")
        );
        let block = |gain: &str, x: &str, no_delta: bool| {
            let (reuse, render) = if no_delta { ("", "") } else { ("0", "000") };
            concat(&[
                "0", reuse, gain, render, x, "000000", "1", "0000", "11", "0",
            ])
        };
        let expected = concat(&[
            "1100",
            "1",
            "0",
            "010",
            "000000",
            "00",
            "010000",
            "01",
            &block("1", "000000", true),
            &block("0010", "111110", false),
            &block("0010", "111110", true),
            &block("1", "000000", false),
        ]);
        let mut written = BitWriter::new(32).expect("上限合法");
        written.write_bytes(&bytes).expect("放得下");
        let written = written.bit_string();
        assert_eq!(written.get(..expected.len()), Some(expected.as_str()));
        assert!(
            written
                .get(expected.len()..)
                .is_some_and(|pad| pad.len() < 8 && !pad.contains('1'))
        );
    }

    #[test]
    fn a_dependent_first_block_writes_the_reuse_and_position_flags() {
        let block = OamdBlock::new(0, 512, vec![props(ObjectGain::UNITY, at(15, 0, 0))]).unwrap();
        let frame = OamdFrame::new(0, vec![block]).unwrap();
        assert!(!frame.is_independent());
        let bytes = write_oamd_substream(&frame, 16).unwrap();
        let bits = bits_of(|w| w.write_bytes(&bytes));
        let expected = concat(&[
            "1100", "1", "0", "001", "000000", "01", // 公共、定时（R = 512）
            "0", "0", "1", "00", "0", // active、基本信息、渲染复用、绝对位置
            "001111", "000000", "1", "0000", "11", "0",
        ]);
        assert!(bits.starts_with(&expected));
        assert!(
            bits.get(expected.len()..)
                .is_some_and(|pad| pad.len() < 8 && !pad.contains('1'))
        );
    }

    #[test]
    fn frames_validate_block_layout() {
        let one = |factor| {
            OamdBlock::new(factor, 0, vec![props(ObjectGain::UNITY, at(0, 0, 0))]).expect("块合法")
        };
        assert!(OamdFrame::new(0, vec![]).is_err());
        assert!(OamdFrame::new(32, vec![one(0)]).is_err());
        assert!(OamdFrame::new(31, (0..7).map(one).collect()).is_ok());
        assert_eq!(
            OamdFrame::new(0, (0..8).map(one).collect()),
            Err(Error::OamdFieldOutOfRange {
                field: "num_obj_info_blocks",
                value: 8
            })
        );
        assert_eq!(
            OamdFrame::new(0, vec![one(3), one(3)]),
            Err(Error::OamdBlocksOutOfOrder { block: 1 })
        );
        let two =
            OamdBlock::new(5, 0, vec![props(ObjectGain::UNITY, at(0, 0, 0)); 2]).expect("块合法");
        assert_eq!(
            OamdFrame::new(0, vec![one(0), two]),
            Err(Error::OamdObjectCountMismatch {
                block: 1,
                expected: 1,
                found: 2
            })
        );
        assert!(OamdBlock::new(64, 0, vec![props(ObjectGain::UNITY, at(0, 0, 0))]).is_err());
        assert!(OamdBlock::new(0, 2048, vec![props(ObjectGain::UNITY, at(0, 0, 0))]).is_err());
        assert!(OamdBlock::new(0, 0, vec![]).is_err());
    }

    /// ADR-0012 第 5 条的复用写法：期望位串按 `TS103190-2:v1.3.1:6.2.8.5` 的语法逐字段拼出。
    #[cfg(feature = "ajoc-tables")]
    mod reuse {
        use super::*;

        /// 关闭 trim 的一字节附加表。
        const TRIM: &str = "1000010000000";

        fn coded(frame: &OamdFrame, independent: bool, coding: OamdCoding<'_>) -> String {
            bits_of(|w| {
                write_coded_object_major_dyndata(
                    w,
                    frame,
                    independent,
                    ObjectTrim::Disabled,
                    coding,
                )
            })
        }

        fn lfe(frame: &OamdFrame, independent: bool, coding: OamdCoding<'_>) -> String {
            bits_of(|w| write_lfe_dyndata(w, frame, independent, ObjectTrim::Disabled, coding))
        }

        fn minus_six() -> ObjectGain {
            ObjectGain::from_db(-6).expect("范围内")
        }

        /// 依赖帧首块与前帧参照比较，其后各块与本帧上一块比较；相同的一组只写复用标志，不同的一组写全部属性，
        /// 渲染信息另写 `b_render_info_partial_reuse = 0`。对象按 object-major 顺序写出。
        #[test]
        fn dependent_blocks_reuse_only_identical_groups() {
            let first = props(minus_six(), at(15, 0, 0));
            let second = props(ObjectGain::UNITY, at(62, 31, 0));
            let blocks = vec![
                OamdBlock::new(0, 0, vec![first, second]).expect("块合法"),
                OamdBlock::new(
                    4,
                    0,
                    vec![
                        props(minus_six(), at(0, 0, 0)),
                        props(ObjectGain::SILENT, at(62, 31, 0)),
                    ],
                )
                .expect("块合法"),
            ];
            let frame = OamdFrame::new(0, blocks).expect("帧合法");
            let previous = [first, second];
            let reused = coded(
                &frame,
                false,
                OamdCoding::Reuse {
                    previous: Some(&previous),
                },
            );
            let expected = concat(&[
                // 对象 0：首块两组都同参照；第 1 块增益相同、位置改为 (0, 0, 0)。
                "0", "1", "1", TRIM, //
                "0", "1", "0", "0", "0", "000000", "000000", "1", "0000", "11", TRIM,
                // 对象 1：首块两组都同参照；第 1 块改为静音、位置不变。
                "0", "1", "1", TRIM, //
                "0", "0", "0010", "1", TRIM,
            ]);
            assert_eq!(reused, expected);
            // 显式写法与直接对象的写法逐位相同。
            assert_eq!(
                coded(&frame, false, OamdCoding::Explicit),
                bits_of(|w| write_object_major_dyndata(w, &frame, false, ObjectTrim::Disabled))
            );
            // 没有前帧参照时首块写全部属性，第 1 块仍与首块比较。
            let without = coded(&frame, false, OamdCoding::Reuse { previous: None });
            let explicit_first = |gain: &str, x: &str, y: &str| {
                concat(&["0", "0", gain, "0", "0", "0", x, y, "1", "0000", "11", TRIM])
            };
            let expected = concat(&[
                &explicit_first("000010100", "001111", "000000"),
                "0",
                "1",
                "0",
                "0",
                "0",
                "000000",
                "000000",
                "1",
                "0000",
                "11",
                TRIM,
                &explicit_first("1", "111110", "011111"),
                "0",
                "0",
                "0010",
                "1",
                TRIM,
            ]);
            assert_eq!(without, expected);
        }

        /// 帧内各块与本帧上一块比较，而不是与前帧参照比较：参照为 P 时，Q、Q、P 三块依次写全部属性、复用、
        /// 全部属性。
        #[test]
        fn later_blocks_compare_with_the_block_before() {
            let p = props(ObjectGain::UNITY, at(0, 0, 0));
            let q = props(minus_six(), at(62, 0, 0));
            let frame = OamdFrame::new(
                0,
                [0, 1, 2]
                    .into_iter()
                    .zip([q, q, p])
                    .map(|(factor, block)| OamdBlock::new(factor, 0, vec![block]).expect("块合法"))
                    .collect(),
            )
            .expect("帧合法");
            let previous = [p];
            let expected = concat(&[
                "0",
                "0",
                "000010100",
                "0",
                "0",
                "0",
                "111110",
                "000000",
                "1",
                "0000",
                "11",
                TRIM,
                "0",
                "1",
                "1",
                TRIM, //
                "0",
                "0",
                "1",
                "0",
                "0",
                "0",
                "000000",
                "000000",
                "1",
                "0000",
                "11",
                TRIM,
            ]);
            assert_eq!(
                coded(
                    &frame,
                    false,
                    OamdCoding::Reuse {
                        previous: Some(&previous)
                    }
                ),
                expected
            );
        }

        /// I 帧首块没有复用标志，写绝对属性；同帧后续块与首块比较。省去全部块时没有位。
        #[test]
        fn iframe_first_blocks_stay_absolute() {
            let only = props(ObjectGain::UNITY, at(31, 0, 0));
            let frame = OamdFrame::new(
                0,
                vec![
                    OamdBlock::new(0, 0, vec![only]).expect("块合法"),
                    OamdBlock::new(1, 0, vec![only]).expect("块合法"),
                ],
            )
            .expect("帧合法");
            let previous = [props(minus_six(), at(0, 0, 0))];
            let expected = concat(&[
                "0", "1", "011111", "000000", "1", "0000", "11", TRIM, //
                "0", "1", "1", TRIM,
            ]);
            for previous in [Some(previous.as_slice()), None] {
                assert_eq!(
                    coded(&frame, true, OamdCoding::Reuse { previous }),
                    expected
                );
            }
            assert_eq!(coded(&frame, true, OamdCoding::Omitted), "");
            assert_eq!(coded(&frame, false, OamdCoding::Omitted), "");
        }

        /// LFE 只有基本信息：首块在 I 帧写缺省基本信息，复用标志可写且有参照时写 1；省去全部块时没有位。
        #[test]
        fn lfe_blocks_reuse_the_default_basic_information() {
            let frame = OamdFrame::new(
                0,
                vec![
                    OamdBlock::new(0, 0, vec![props(ObjectGain::UNITY, at(0, 0, 0))])
                        .expect("块合法"),
                    OamdBlock::new(2, 0, vec![props(ObjectGain::UNITY, at(0, 0, 0))])
                        .expect("块合法"),
                ],
            )
            .expect("帧合法");
            let previous = [props(ObjectGain::UNITY, at(0, 0, 0))];
            let with = OamdCoding::Reuse {
                previous: Some(&previous),
            };
            let without = OamdCoding::Reuse { previous: None };
            let block = |flags: &str| concat(&["0", flags, TRIM]);
            assert_eq!(lfe(&frame, true, with), block("1") + &block("1"));
            assert_eq!(lfe(&frame, false, with), block("1") + &block("1"));
            assert_eq!(lfe(&frame, false, without), block("01") + &block("1"));
            assert_eq!(
                lfe(&frame, false, OamdCoding::Explicit),
                block("01") + &block("01")
            );
            assert_eq!(
                lfe(&frame, true, OamdCoding::Explicit),
                block("1") + &block("01")
            );
            assert_eq!(lfe(&frame, false, OamdCoding::Omitted), "");
        }

        /// 省去全部块时，定时数据只写 `sample_offset = 0` 和 `num_obj_info_blocks = 0`；其余写法照常写块。
        #[test]
        fn omitted_frames_keep_only_the_timing_header() {
            let block = OamdBlock::new(0, 512, vec![props(ObjectGain::UNITY, at(0, 0, 0))])
                .expect("块合法");
            let frame = OamdFrame::new(16, vec![block]).expect("帧合法");
            assert_eq!(
                bits_of(|w| write_coded_timing_data(w, &frame, OamdCoding::Omitted)),
                "0000"
            );
            let written = bits_of(|w| write_timing_data(w, &frame));
            for coding in [OamdCoding::Explicit, OamdCoding::Reuse { previous: None }] {
                assert_eq!(
                    bits_of(|w| write_coded_timing_data(w, &frame, coding)),
                    written
                );
            }
        }

        /// 参照的对象数须与 OAMD 相同，在写入任何位之前核对。
        #[test]
        fn references_must_cover_every_object() {
            let frame = OamdFrame::new(
                0,
                vec![
                    OamdBlock::new(0, 0, vec![props(ObjectGain::UNITY, at(0, 0, 0)); 2])
                        .expect("块合法"),
                ],
            )
            .expect("帧合法");
            let previous = [props(ObjectGain::UNITY, at(0, 0, 0))];
            let mut w = BitWriter::new(64).expect("上限合法");
            assert_eq!(
                write_coded_object_major_dyndata(
                    &mut w,
                    &frame,
                    false,
                    ObjectTrim::Disabled,
                    OamdCoding::Reuse {
                        previous: Some(&previous)
                    },
                ),
                Err(Error::OamdObjectCountMismatch {
                    block: 0,
                    expected: 2,
                    found: 1
                })
            );
            assert_eq!(w.bit_len(), 0);
        }
    }

    /// 跨帧参照只在省去全部块不改变轨迹时允许省略（ADR-0012 第 5 条）。
    #[cfg(all(feature = "spec-tables", feature = "ajoc-tables"))]
    #[test]
    fn omission_needs_a_settled_identical_resend() {
        let here = props(ObjectGain::UNITY, at(31, 0, 0));
        let there = props(ObjectGain::UNITY, at(31, 62, 0));
        let resend = |properties| {
            OamdFrame::new(
                0,
                vec![OamdBlock::new(0, 0, vec![properties]).expect("块合法")],
            )
            .expect("帧合法")
        };
        let history = OamdHistory::after(&resend(here), 3);
        assert_eq!(history.objects(), [here]);
        assert!(history.can_omit(&resend(here), 4));
        assert!(history.can_omit(&resend(here), 8));
        assert!(!history.can_omit(&resend(here), 9));
        assert!(!history.can_omit(&resend(there), 4));
        // 两块、帧首以外的偏移或正的过渡时长都不是重发。
        let two = OamdFrame::new(
            0,
            vec![
                OamdBlock::new(0, 0, vec![here]).expect("块合法"),
                OamdBlock::new(1, 0, vec![here]).expect("块合法"),
            ],
        )
        .expect("帧合法");
        assert!(!history.can_omit(&two, 4));
        let offset = OamdFrame::new(8, vec![OamdBlock::new(0, 0, vec![here]).expect("块合法")])
            .expect("帧合法");
        assert!(!history.can_omit(&offset, 4));
        let ramp = OamdFrame::new(0, vec![OamdBlock::new(0, 1, vec![here]).expect("块合法")])
            .expect("帧合法");
        assert!(!history.can_omit(&ramp, 4));
        // 第 3 帧 u = 1024 起的渐变：时长 1024 时在第 4 帧帧首走完，1025 时还差一个采样。
        let ramped = |duration| {
            let frame = OamdFrame::new(
                0,
                vec![
                    OamdBlock::new(0, 0, vec![there]).expect("块合法"),
                    OamdBlock::new(32, duration, vec![here]).expect("块合法"),
                ],
            )
            .expect("帧合法");
            OamdHistory::after(&frame, 3)
        };
        assert!(ramped(1024).can_omit(&resend(here), 4));
        assert!(!ramped(1025).can_omit(&resend(here), 4));
        assert!(ramped(1025).can_omit(&resend(here), 5));
    }
}
