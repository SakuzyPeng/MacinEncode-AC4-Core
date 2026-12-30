//! 直接对象的对象元数据输入，以及把输入时间线排成每帧的 OAMD 更新块（ADR-0002 第 4–6 条、ADR-0004 第 5、6 条）。
//!
//! 每个对象有位置和增益两条时间线：采样 0 处处理事件前的初值，加按采样排序的事件。事件在采样 `t` 开始，
//! 历时 `d` 个采样到达目标值；`d = 0` 时在 `t` 处立即取目标值。增益在线性倍率域插值。
//!
//! 第 `k` 帧的更新块在输入采样 `k × 2048 + Δ + sample_offset + 32 × block_offset_factor` 生效，`Δ` 为
//! [`FRAME_ORIGIN`]。一帧的块共用 `sample_offset`，最多 7 块，第 0 块固定取 `block_offset_factor = 0` 并发送绝对属性。
//! 块的过渡时长对组内全部对象共用。排块时：
//!
//! - 位置只接受静态值和时长为 0 的跳变，跳变所在的块取 `ramp_duration = 0`；
//! - 增益跳变在 `t` 生效；增益渐变在 `t + 1` 生效，按 [`GainRamps`] 选定的步数约定写过渡时长；
//! - 块生效时仍在渐变的对象重发原目标，按剩余步数续写；
//! - 两个对象在同一块需要不同的步数时，较长的一路在较短一路结束处写中间目标，并在下一采样另起一块。
//!   中间目标须能精确编码，下一块须落在网格上。
//!
//! 任何一步无法保持输入轨迹时，在编码前返回带对象和采样位置的 [`Error::Metadata`]。

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use crate::error::{Error, MetadataIssue, Result};
use crate::frame::{FRAME_LENGTH, MAX_OBJECTS};
use crate::oamd::{
    BLOCK_OFFSET_UNIT, MAX_OAMD_BLOCKS, OamdBlock, OamdFrame, ObjectGain, ObjectPosition,
    ObjectProperties,
};

/// 帧原点 `Δ`：第 `k` 帧的 OAMD 帧内偏移从输入采样 `k × 2048 + Δ` 起算。
///
/// 这是 ADR-0004 第 6 条在本项目的单声道本体与 ICLForge 对象接口上实测的值，与首个分析窗的起点相同。
/// 第 0 帧覆盖输入 `[−2048, 0)`，是首个呈现采样之前的预卷。
pub const FRAME_ORIGIN: i64 = -2048;

/// 事件起点与终点的上限。在此之内，采样坐标的整数运算不会溢出，换算成 `f64` 也是精确的。
pub const MAX_EVENT_SAMPLE: u64 = 1 << 52;

/// 判定取值落在网格上的容差，单位为网格码值或线性增益。工程选择：远小于网格间距，又容得下十进制输入的舍入。
const GRID_TOLERANCE: f64 = 1e-9;

/// 帧长，换成采样坐标的类型。
const FRAME: i64 = FRAME_LENGTH as i64;

/// 更新块的网格间距。
const GRID: i64 = BLOCK_OFFSET_UNIT as i64;

/// 输入房间坐标（ADR-0002 第 5 条）：与 ADM Cartesian 对象坐标同向，X 向右、Y 向前、Z 向上，各轴取值 `[−1, 1]`。
///
/// 换算到 AC-4 房间坐标为 `X = (x + 1) / 2`、`Y = (1 − y) / 2`、`Z = z`。前墙中心 `(0, 1, 0)` 对应 `(0.5, 0, 0)`，
/// 后墙中心 `(0, −1, 0)` 对应 `(0.5, 1, 0)`。Z 不变换是工程选择。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RoomPosition {
    /// 向右为正。
    pub x: f64,
    /// 向前为正。
    pub y: f64,
    /// 向上为正。
    pub z: f64,
}

/// 时间线上的一个事件：在采样 `sample` 开始，历时 `duration` 个采样到达 `target`（ADR-0002 第 5 条）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Event<T> {
    /// 起点，整数采样。
    pub sample: u64,
    /// 过渡时长，单位为采样；0 表示在起点立即取目标值。
    pub duration: u64,
    /// 目标值。
    pub target: T,
}

/// 一条属性时间线：采样 0 处处理事件前的初值，加按 `sample` 非降序排列的事件。同一采样的事件按给定顺序执行。
#[derive(Debug, Clone, PartialEq)]
pub struct Timeline<T> {
    /// 初值，首个事件之前一直保持。
    pub initial: T,
    /// 事件。
    pub events: Vec<Event<T>>,
}

impl<T> Timeline<T> {
    /// 没有事件、全程保持初值的时间线。
    #[must_use]
    pub const fn fixed(initial: T) -> Self {
        Self {
            initial,
            events: Vec::new(),
        }
    }
}

/// 一个动态对象的元数据。位置和增益的时间线相互独立。
#[derive(Debug, Clone, PartialEq)]
pub struct ObjectMetadata {
    /// 输入房间坐标中的位置。
    pub position: Timeline<RoomPosition>,
    /// 增益，单位为 dB；`f64::NEG_INFINITY` 表示静音。
    pub gain_db: Timeline<f64>,
}

/// 增益渐变的写法（ADR-0004 第 6 条）。
///
/// 两种约定都把从 `t` 开始、在 `t + d` 到达目标的渐变放在 `t + 1` 生效，差别在过渡时长与步数的关系。
/// 跨播放器逐采样一致的增益渐变尚未列入能力描述，所以缺省拒绝渐变。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GainRamps {
    /// 只接受增益跳变，正时长的增益事件返回错误。
    #[default]
    Reject,
    /// TS 103 448 伪代码 19 在每采样只递减一次剩余时长的假设下，块走 `ramp_duration + 1` 步，写 `R = d − 1`。
    /// 单块的 `d` 为 1–2048。
    RPlusOneSteps,
    /// ICLForge `5b4d9cd` 实测的约定：块走 `ramp_duration` 步，`R = 0` 为立即跳变，写 `R = d`。单块的 `d` 为 1–2047。
    RSteps,
}

impl GainRamps {
    /// 走 `steps` 步的块应写的 `ramp_duration`。
    fn ramp_duration(self, steps: i64) -> Option<u16> {
        let duration = match self {
            Self::Reject | Self::RPlusOneSteps => steps.checked_sub(1)?,
            Self::RSteps if steps == 1 => 0,
            Self::RSteps => steps,
        };
        u16::try_from(duration)
            .ok()
            .filter(|&duration| duration <= crate::oamd::MAX_RAMP_DURATION)
            .filter(|_| steps >= 1)
    }
}

/// 全部对象的 OAMD 排布：由元数据一次排出，按帧号取出每帧的 [`OamdFrame`]。
///
/// 构造时校验全部元数据并排出含事件或渐变的帧，所以元数据的问题都在编码前报告（ADR-0002 第 4、6 条）。
#[derive(Debug, Clone, PartialEq)]
pub struct ObjectSchedule {
    /// 含事件或渐变的帧。
    frames: BTreeMap<u64, OamdFrame>,
    curves: Vec<Curves>,
    /// 最晚的事件起点及其对象，用来在输入结束时核对事件都落在输入之内。
    last_event: Option<(usize, u64)>,
}

impl ObjectSchedule {
    /// 校验全部对象的元数据并排出每帧的块。`objects` 的顺序即对象在帧中的顺序。
    ///
    /// # Errors
    ///
    /// - 对象数不是 1 或 2：[`Error::UnsupportedObjectCount`]。
    /// - 元数据超出能力描述或无法排块：[`Error::Metadata`]。
    pub fn new(objects: &[ObjectMetadata], ramps: GainRamps) -> Result<Self> {
        Self::build(objects, ramps, MAX_OBJECTS)
    }

    /// 同 [`Self::new`]，对象数上限由调用方给出。静态核心 A-JOC 最多 15 个对象（ADR-0008 第 1 条），
    /// 一帧的块共用定时，排块规则与对象数无关。
    #[cfg(all(feature = "spec-tables", feature = "ajoc-tables"))]
    pub(crate) fn with_object_limit(
        objects: &[ObjectMetadata],
        ramps: GainRamps,
        max_objects: usize,
    ) -> Result<Self> {
        Self::build(objects, ramps, max_objects)
    }

    fn build(objects: &[ObjectMetadata], ramps: GainRamps, max_objects: usize) -> Result<Self> {
        if objects.is_empty() || objects.len() > max_objects {
            return Err(Error::UnsupportedObjectCount {
                objects: objects.len(),
                max: max_objects,
            });
        }
        let curves = objects
            .iter()
            .enumerate()
            .map(|(object, metadata)| Curves::new(object, metadata, ramps))
            .collect::<Result<Vec<_>>>()?;
        let last_event = objects
            .iter()
            .enumerate()
            .flat_map(|(object, metadata)| {
                let positions = metadata.position.events.iter().map(|event| event.sample);
                let gains = metadata.gain_db.events.iter().map(|event| event.sample);
                positions.chain(gains).map(move |sample| (object, sample))
            })
            .max_by_key(|&(_, sample)| sample);
        let mut schedule = Self {
            frames: BTreeMap::new(),
            curves,
            last_event,
        };
        schedule.plan(ramps)?;
        Ok(schedule)
    }

    /// 第 `k` 帧的 OAMD。没有事件和渐变的帧只有第 0 块，在帧首以 `R = 0` 重发各对象的当前状态。
    #[must_use]
    pub fn frame(&self, k: u64) -> OamdFrame {
        if let Some(frame) = self.frames.get(&k) {
            return frame.clone();
        }
        let start = frame_start(k);
        let objects = self
            .curves
            .iter()
            .map(|curves| curves.held(start))
            .collect();
        let block = OamdBlock::new(0, 0, objects).expect("重发块的偏移、时长和对象数都在范围内");
        OamdFrame::new(0, vec![block]).expect("一块、偏移 0 的帧总是合法的")
    }

    /// 对象 `object` 在输入采样 `sample` 的线性增益和位置，即排块所保持的输入轨迹（ADR-0002 第 5 条）。
    /// 所选步数约定下，按 OAMD 回放得到的增益和位置与之逐采样相同（ADR-0004 第 6 条）。
    /// 首个采样之前取初值。对象序号越界时返回 `None`。
    #[cfg(all(feature = "spec-tables", feature = "ajoc-tables"))]
    pub(crate) fn trajectory(&self, object: usize, sample: i64) -> Option<(f64, ObjectPosition)> {
        let curves = self.curves.get(object)?;
        Some((curves.gain(sample), curves.position(sample)))
    }

    /// 闭区间内各对象走过的位置，以及整段保持的增益；跨增益更新或渐变时返回 None。
    #[cfg(all(feature = "spec-tables", feature = "ajoc-tables"))]
    pub(crate) fn window_properties(
        &self,
        first: i64,
        last: i64,
    ) -> impl Iterator<
        Item = (
            impl Iterator<Item = ObjectPosition> + '_,
            Option<ObjectGain>,
        ),
    > {
        self.curves.iter().map(move |curve| {
            let begin = curve.positions.partition_point(|moved| moved.at <= first);
            let end = curve.positions.partition_point(|moved| moved.at <= last);
            let changes = curve.positions.get(begin..end).expect("区间端点有序");
            let positions =
                core::iter::once(curve.position(first)).chain(changes.iter().map(|moved| moved.to));
            let gain = match curve.active_gain(last) {
                Some(moved) if moved.end > first => None,
                Some(moved) => Some(moved.target),
                None => Some(curve.initial_gain),
            };
            (positions, gain)
        })
    }

    /// 核对事件起点都在输入采样 `[0, input_samples)` 内。
    ///
    /// # Errors
    ///
    /// 有事件起点不小于 `input_samples`：[`Error::Metadata`]，问题为 [`MetadataIssue::EventAfterInput`]。
    pub fn check_events_within(&self, input_samples: u64) -> Result<()> {
        match self.last_event {
            Some((object, sample)) if sample >= input_samples => Err(Error::Metadata {
                object,
                sample,
                issue: MetadataIssue::EventAfterInput,
            }),
            _ => Ok(()),
        }
    }

    /// 按帧号顺序排出含事件或渐变的帧。
    ///
    /// 渐变最多 2048 步，在事件所在帧或下一帧内结束；拆块点也落在这两帧内。所以只需排出事件所在的帧及其下一帧，
    /// 其余帧没有渐变，由 [`Self::frame`] 重发当前状态。
    fn plan(&mut self, ramps: GainRamps) -> Result<()> {
        let mut starts: BTreeMap<i64, Cause> = BTreeMap::new();
        for curves in &self.curves {
            for (sample, cause) in curves.required_starts() {
                starts.entry(sample).or_insert(cause);
            }
        }
        let candidates: BTreeSet<u64> = starts
            .keys()
            .flat_map(|&sample| {
                let frame = frame_of(sample);
                [frame, frame.saturating_add(1)]
            })
            .collect();
        let mut carried: Option<(i64, Cause)> = None;
        let mut previous: Option<u64> = None;
        for k in candidates {
            if let Some((_, cause)) = carried
                && previous.is_none_or(|previous| previous.saturating_add(1) != k)
            {
                return Err(cause.error(MetadataIssue::TrajectoryNotRepresentable));
            }
            previous = Some(k);
            let (frame, next) = self.plan_frame(k, &starts, carried, ramps)?;
            self.frames.insert(k, frame);
            carried = next;
        }
        match carried {
            Some((_, cause)) => Err(cause.error(MetadataIssue::TrajectoryNotRepresentable)),
            None => Ok(()),
        }
    }

    /// 排出第 `k` 帧，返回这一帧和落在下一帧的拆块点。
    ///
    /// 帧内的块依次是第 0 块、事件要求的块和拆块点，按生效采样排列。每个块按输入轨迹重新求需求，
    /// 此前的拆块点由新块的结果取代。
    fn plan_frame(
        &self,
        k: u64,
        starts: &BTreeMap<i64, Cause>,
        carried: Option<(i64, Cause)>,
        ramps: GainRamps,
    ) -> Result<(OamdFrame, Option<(i64, Cause)>)> {
        let start = frame_start(k);
        let end = start.saturating_add(FRAME.saturating_sub(1));
        let events: Vec<(i64, Cause)> = starts
            .range(start..=end)
            .map(|(&sample, &cause)| (sample, cause))
            .collect();
        // 第 0 块取 block_offset_factor = 0，所以全帧的 sample_offset 由最早的块决定。
        let earliest = events
            .first()
            .map(|&(sample, _)| sample)
            .into_iter()
            .chain(carried.map(|(sample, _)| sample))
            .min();
        let residue = earliest.map_or(0, |sample| grid_residue(sample, start));
        for &(sample, cause) in &events {
            if grid_residue(sample, start) != residue {
                return Err(cause.error(MetadataIssue::UpdateOffGrid));
            }
        }
        let first = start.saturating_add(residue);
        let mut queue: VecDeque<(i64, Option<Cause>)> = events
            .iter()
            .map(|&(sample, cause)| (sample, Some(cause)))
            .collect();
        if queue.front().is_none_or(|&(sample, _)| sample != first) {
            queue.push_front((first, None));
        }
        let mut split = carried;
        let mut blocks = Vec::new();
        loop {
            let (sample, cause) = match (queue.front().copied(), split) {
                (Some((event, _)), Some((cut, cause))) if cut < event => (cut, Some(cause)),
                (Some(next), _) => {
                    queue.pop_front();
                    next
                }
                (None, Some((cut, cause))) if cut <= end => (cut, Some(cause)),
                (None, _) => break,
            };
            // 后续事件可以取代早先安排的拆块点。只检查实际选中的点。
            if grid_residue(sample, start) != residue {
                let cause = cause.expect("事件和第 0 块已对齐，偏离网格的点来自拆块");
                return Err(cause.error(MetadataIssue::TrajectoryNotRepresentable));
            }
            if blocks.len() >= MAX_OAMD_BLOCKS {
                let cause = cause.expect("第 0 块之后的块都由事件或拆块点引起");
                return Err(cause.error(MetadataIssue::TooManyBlocks));
            }
            let planned = self.block_at(sample, ramps)?;
            let factor = sample
                .saturating_sub(first)
                .checked_div(GRID)
                .and_then(|factor| u8::try_from(factor).ok())
                .expect("帧内采样的偏移因子不超过 63");
            blocks.push(
                OamdBlock::new(factor, planned.ramp_duration, planned.objects)
                    .expect("偏移因子和过渡时长已校验"),
            );
            split = planned.split;
        }
        let sample_offset = u8::try_from(residue).expect("网格余数小于 32");
        let frame = OamdFrame::new(sample_offset, blocks).expect("块数、偏移和顺序已在排块时校验");
        Ok((frame, split.filter(|&(cut, _)| cut > end)))
    }

    /// 在输入采样 `sample` 生效的块：共用步数、各对象的目标和可能的拆块点。
    fn block_at(&self, sample: i64, ramps: GainRamps) -> Result<PlannedBlock> {
        let needs: Vec<Need> = self
            .curves
            .iter()
            .map(|curves| curves.need(sample))
            .collect();
        let constrained = needs
            .iter()
            .filter_map(|need| need.steps().map(|steps| (steps, need.cause())))
            .min_by_key(|&(steps, _)| steps);
        let steps = constrained.map_or(1, |(steps, _)| steps);
        let mut objects = Vec::with_capacity(needs.len());
        let mut split = None;
        for need in &needs {
            let gain = match need.gain {
                GainNeed::Hold(gain) => gain,
                GainNeed::Ramp {
                    steps: own, target, ..
                } if own == steps => target,
                GainNeed::Ramp { ramp, cause, .. } => {
                    // 较长的一路在共用块的最后一步取中间值，从下一采样起另起一块续写。
                    let last = sample.saturating_add(steps.saturating_sub(1));
                    let gain = gain_from_linear(ramp.value(last))
                        .ok_or_else(|| cause.error(MetadataIssue::TrajectoryNotRepresentable))?;
                    split = Some((sample.saturating_add(steps), cause));
                    gain
                }
            };
            objects.push(ObjectProperties {
                gain,
                position: need.position,
            });
        }
        let ramp_duration = match (ramps.ramp_duration(steps), constrained) {
            (Some(duration), _) => duration,
            (None, Some((_, cause))) => return Err(cause.error(MetadataIssue::RampTooLong)),
            (None, None) => 0,
        };
        Ok(PlannedBlock {
            ramp_duration,
            objects,
            split,
        })
    }
}

/// 一个块的排布结果。
struct PlannedBlock {
    ramp_duration: u16,
    objects: Vec<ObjectProperties>,
    split: Option<(i64, Cause)>,
}

/// 错误所指的对象和输入事件。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Cause {
    object: usize,
    sample: u64,
}

impl Cause {
    const fn error(self, issue: MetadataIssue) -> Error {
        Error::Metadata {
            object: self.object,
            sample: self.sample,
            issue,
        }
    }
}

/// 一个对象在块生效采样处的需求。
#[derive(Debug, Clone, Copy)]
struct Need {
    gain: GainNeed,
    position: ObjectPosition,
    /// 位置在这一采样跳变时，块须立即生效。
    position_jump: Option<Cause>,
}

#[derive(Debug, Clone, Copy)]
enum GainNeed {
    /// 增益不变，重发当前值。
    Hold(ObjectGain),
    /// 增益正按 `ramp` 变化，到目标还需 `steps` 步（含当前采样）。
    Ramp {
        steps: i64,
        target: ObjectGain,
        ramp: GainMove,
        cause: Cause,
    },
}

impl Need {
    /// 这一对象要求的步数；不受约束时为 `None`。
    fn steps(&self) -> Option<i64> {
        let gain = match self.gain {
            GainNeed::Hold(_) => None,
            GainNeed::Ramp { steps, .. } => Some(steps),
        };
        match (gain, self.position_jump) {
            (Some(steps), Some(_)) => Some(steps.min(1)),
            (Some(steps), None) => Some(steps),
            (None, Some(_)) => Some(1),
            (None, None) => None,
        }
    }

    /// 约束这一对象的事件；位置跳变优先，因为它要求最少的步数。
    fn cause(&self) -> Cause {
        match (self.position_jump, self.gain) {
            (Some(cause), _) | (None, GainNeed::Ramp { cause, .. }) => cause,
            (None, GainNeed::Hold(_)) => Cause {
                object: 0,
                sample: 0,
            },
        }
    }
}

/// 一个对象的位置和增益轨迹。
#[derive(Debug, Clone, PartialEq)]
struct Curves {
    object: usize,
    initial_gain: ObjectGain,
    gains: Vec<GainMove>,
    initial_position: ObjectPosition,
    positions: Vec<PositionMove>,
}

/// 增益在 `(base, end]` 上从 `from` 线性走到 `to`，下一次变化生效时取代这条曲线。
/// 跳变写成 `base = t − 1`、`end = t`，渐变写成 `base = t`、`end = t + d`。
#[derive(Debug, Clone, Copy, PartialEq)]
struct GainMove {
    base: i64,
    end: i64,
    from: f64,
    to: f64,
    target: ObjectGain,
    event: u64,
}

impl GainMove {
    /// 按这次变化的直线在采样 `sample` 的取值，起点之前取 `from`，终点之后取 `to`。
    fn value(&self, sample: i64) -> f64 {
        if sample <= self.base {
            self.from
        } else if sample >= self.end {
            self.to
        } else {
            let done = sample.saturating_sub(self.base) as f64;
            let total = self.end.saturating_sub(self.base) as f64;
            self.from + (self.to - self.from) * done / total
        }
    }

    /// 取值是否改变。不变的事件只用来截断此前的渐变。
    fn changes(&self) -> bool {
        (self.to - self.from).abs() > GRID_TOLERANCE
    }
}

/// 位置在采样 `at` 跳变到 `to`。
#[derive(Debug, Clone, Copy, PartialEq)]
struct PositionMove {
    at: i64,
    to: ObjectPosition,
    event: u64,
}

impl Curves {
    fn new(object: usize, metadata: &ObjectMetadata, ramps: GainRamps) -> Result<Self> {
        let initial_position = position_code(metadata.position.initial).ok_or(Error::Metadata {
            object,
            sample: 0,
            issue: MetadataIssue::PositionOffGrid,
        })?;
        let mut positions: Vec<PositionMove> = Vec::new();
        let mut previous = 0;
        for event in &metadata.position.events {
            let cause = Cause {
                object,
                sample: event.sample,
            };
            check_event(event.sample, event.duration, previous, cause)?;
            previous = event.sample;
            if event.duration != 0 {
                return Err(cause.error(MetadataIssue::PositionTransition));
            }
            let to = position_code(event.target)
                .ok_or_else(|| cause.error(MetadataIssue::PositionOffGrid))?;
            let at = sample_coordinate(event.sample);
            if positions.last().is_some_and(|moved| moved.at == at) {
                positions.pop();
            }
            if to != positions.last().map_or(initial_position, |moved| moved.to) {
                positions.push(PositionMove {
                    at,
                    to,
                    event: event.sample,
                });
            }
        }

        let initial_gain = gain_code(metadata.gain_db.initial).ok_or(Error::Metadata {
            object,
            sample: 0,
            issue: MetadataIssue::GainOffGrid,
        })?;
        let mut curves = Self {
            object,
            initial_gain,
            gains: Vec::new(),
            initial_position,
            positions,
        };
        let mut previous = 0;
        for event in &metadata.gain_db.events {
            let cause = Cause {
                object,
                sample: event.sample,
            };
            check_event(event.sample, event.duration, previous, cause)?;
            previous = event.sample;
            let duration = sample_coordinate(event.duration);
            if duration > 0 {
                if ramps == GainRamps::Reject {
                    return Err(cause.error(MetadataIssue::GainTransition));
                }
                if ramps.ramp_duration(duration).is_none() {
                    return Err(cause.error(MetadataIssue::RampTooLong));
                }
            }
            let target =
                gain_code(event.target).ok_or_else(|| cause.error(MetadataIssue::GainOffGrid))?;
            let t = sample_coordinate(event.sample);
            // 跳变改写 t 起的取值，渐变从 t 的实际值出发、改写 t 之后的取值。
            let (base, end) = if duration == 0 {
                (t.saturating_sub(1), t)
            } else {
                (t, t.saturating_add(duration))
            };
            while curves.gains.last().is_some_and(|moved| moved.base >= base) {
                curves.gains.pop();
            }
            let last = curves.gains.last();
            // 跳变可恰好落在旧渐变的自然终点。目标已经达到并保持时无需新块。
            if last.map_or(target == initial_gain, |moved| {
                moved.target == target && moved.end <= t
            }) {
                continue;
            }
            let from = last.map_or_else(|| initial_gain.linear(), |moved| moved.value(base));
            curves.gains.push(GainMove {
                base,
                end,
                from,
                to: target.linear(),
                target,
                event: event.sample,
            });
        }
        Ok(curves)
    }

    /// 需要另起一块的采样：增益每次变化的第一步，位置每次跳变的采样。不改变取值、也不截断渐变的事件不需要块。
    fn required_starts(&self) -> Vec<(i64, Cause)> {
        let mut starts = Vec::new();
        let mut previous: Option<&GainMove> = None;
        for moved in &self.gains {
            let interrupts =
                previous.is_some_and(|before| before.changes() && before.end > moved.base);
            if moved.changes() || interrupts {
                starts.push((
                    moved.base.saturating_add(1),
                    Cause {
                        object: self.object,
                        sample: moved.event,
                    },
                ));
            }
            previous = Some(moved);
        }
        for moved in &self.positions {
            starts.push((
                moved.at,
                Cause {
                    object: self.object,
                    sample: moved.event,
                },
            ));
        }
        starts
    }

    /// 截至采样 `sample` 起作用的最后一次增益变化。
    fn active_gain(&self, sample: i64) -> Option<&GainMove> {
        let count = self.gains.partition_point(|moved| moved.base < sample);
        self.gains.get(..count)?.last()
    }

    /// 在采样 `sample` 或之前最后一次实际改变位置的事件。
    fn active_position(&self, sample: i64) -> Option<&PositionMove> {
        let count = self.positions.partition_point(|moved| moved.at <= sample);
        self.positions.get(..count)?.last()
    }

    /// 输入增益轨迹在采样 `sample` 的线性倍率。
    #[cfg(all(feature = "spec-tables", feature = "ajoc-tables"))]
    fn gain(&self, sample: i64) -> f64 {
        self.active_gain(sample)
            .map_or_else(|| self.initial_gain.linear(), |moved| moved.value(sample))
    }

    /// 输入位置轨迹在采样 `sample` 的值。
    fn position(&self, sample: i64) -> ObjectPosition {
        self.active_position(sample)
            .map_or(self.initial_position, |moved| moved.to)
    }

    /// 在采样 `sample` 生效的块对这个对象的需求。
    fn need(&self, sample: i64) -> Need {
        let moved = self.active_position(sample);
        let position = moved.map_or(self.initial_position, |moved| moved.to);
        let position_jump = moved.filter(|moved| moved.at == sample).map(|moved| Cause {
            object: self.object,
            sample: moved.event,
        });
        let gain = match self.active_gain(sample) {
            Some(moved) if moved.changes() && sample <= moved.end => GainNeed::Ramp {
                steps: moved.end.saturating_sub(sample).saturating_add(1),
                target: moved.target,
                ramp: *moved,
                cause: Cause {
                    object: self.object,
                    sample: moved.event,
                },
            },
            other => GainNeed::Hold(other.map_or(self.initial_gain, |moved| moved.target)),
        };
        Need {
            gain,
            position,
            position_jump,
        }
    }

    /// 增益不在变化时的当前值，总是某个输入值。
    fn held_gain(&self, sample: i64) -> ObjectGain {
        self.active_gain(sample)
            .map_or(self.initial_gain, |moved| moved.target)
    }

    /// 没有事件的帧在帧首重发的属性。
    fn held(&self, sample: i64) -> ObjectProperties {
        ObjectProperties {
            gain: self.held_gain(sample),
            position: self.position(sample),
        }
    }
}

/// 事件须按采样非降序排列，起点和终点不超过 [`MAX_EVENT_SAMPLE`]。
fn check_event(sample: u64, duration: u64, previous: u64, cause: Cause) -> Result<()> {
    if sample < previous {
        return Err(cause.error(MetadataIssue::EventsOutOfOrder));
    }
    if sample
        .checked_add(duration)
        .is_none_or(|end| end > MAX_EVENT_SAMPLE)
    {
        return Err(cause.error(MetadataIssue::RampTooLong));
    }
    Ok(())
}

/// 已校验不超过 [`MAX_EVENT_SAMPLE`] 的采样换成带符号坐标。
fn sample_coordinate(sample: u64) -> i64 {
    i64::try_from(sample).unwrap_or(i64::MAX)
}

/// 第 `k` 帧覆盖的首个输入采样。
fn frame_start(k: u64) -> i64 {
    i64::try_from(k)
        .ok()
        .and_then(|k| k.checked_mul(FRAME))
        .and_then(|offset| offset.checked_add(FRAME_ORIGIN))
        .unwrap_or(i64::MAX)
}

/// 输入采样所在的帧号。事件起点不小于 0，总在第 1 帧及以后。
fn frame_of(sample: i64) -> u64 {
    let offset = sample.saturating_sub(FRAME_ORIGIN).max(0);
    u64::try_from(offset.checked_div(FRAME).unwrap_or(0)).unwrap_or(0)
}

/// 采样相对帧首的偏移除以 32 的余数，即这一采样要求的 `sample_offset`。
fn grid_residue(sample: i64, start: i64) -> i64 {
    sample
        .saturating_sub(start)
        .checked_rem_euclid(GRID)
        .unwrap_or(0)
}

/// 把输入坐标换成标准精度的码值，不在网格上时返回 `None`。
fn position_code(position: RoomPosition) -> Option<ObjectPosition> {
    let max_xy = i32::from(ObjectPosition::MAX_XY);
    let max_z = i32::from(ObjectPosition::MAX_Z);
    let half = f64::from(max_xy) / 2.0;
    let x = grid_code((position.x + 1.0) * half, 0, max_xy)?;
    let y = grid_code((1.0 - position.y) * half, 0, max_xy)?;
    let z = grid_code(position.z * f64::from(max_z), max_z.saturating_neg(), max_z)?;
    ObjectPosition::new(
        u8::try_from(x).ok()?,
        u8::try_from(y).ok()?,
        i8::try_from(z).ok()?,
    )
    .ok()
}

/// 把 dB 增益换成码流取值：−49 到 +15 的整数 dB 或静音，否则返回 `None`。
fn gain_code(db: f64) -> Option<ObjectGain> {
    if db.is_infinite() && db.is_sign_negative() {
        return Some(ObjectGain::SILENT);
    }
    let db = grid_code(db, -49, 15)?;
    ObjectGain::from_db(i8::try_from(db).ok()?).ok()
}

/// 把渐变途中的线性值换成码流取值；只有恰好等于某个可编码增益时才成功。
fn gain_from_linear(value: f64) -> Option<ObjectGain> {
    if value.abs() <= GRID_TOLERANCE {
        return Some(ObjectGain::SILENT);
    }
    if !(value.is_finite() && value > 0.0) {
        return None;
    }
    let db = libm::round(20.0 * libm::log10(value));
    if !(-49.0..=15.0).contains(&db) {
        return None;
    }
    let gain = ObjectGain::from_db(db as i8).ok()?;
    ((gain.linear() - value).abs() <= GRID_TOLERANCE).then_some(gain)
}

/// 取最近的整数，偏离超过容差或超出 `[min, max]` 时返回 `None`。
fn grid_code(value: f64, min: i32, max: i32) -> Option<i32> {
    if !value.is_finite() {
        return None;
    }
    let rounded = libm::round(value);
    if (value - rounded).abs() > GRID_TOLERANCE
        || rounded < f64::from(min)
        || rounded > f64::from(max)
    {
        return None;
    }
    Some(rounded as i32)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SILENT: f64 = f64::NEG_INFINITY;

    fn at(x: f64, y: f64, z: f64) -> RoomPosition {
        RoomPosition { x, y, z }
    }

    /// AC-4 左前角 `(0, 0, 0)`：输入坐标 `(−1, 1, 0)`。
    const LEFT_FRONT: RoomPosition = RoomPosition {
        x: -1.0,
        y: 1.0,
        z: 0.0,
    };

    /// AC-4 右前角 `(1, 0, 0)`：输入坐标 `(1, 1, 0)`。
    const RIGHT_FRONT: RoomPosition = RoomPosition {
        x: 1.0,
        y: 1.0,
        z: 0.0,
    };

    fn jump<T>(sample: u64, target: T) -> Event<T> {
        Event {
            sample,
            duration: 0,
            target,
        }
    }

    fn ramp<T>(sample: u64, duration: u64, target: T) -> Event<T> {
        Event {
            sample,
            duration,
            target,
        }
    }

    fn object(gain: f64, events: Vec<Event<f64>>) -> ObjectMetadata {
        ObjectMetadata {
            position: Timeline::fixed(LEFT_FRONT),
            gain_db: Timeline {
                initial: gain,
                events,
            },
        }
    }

    fn moving(position: RoomPosition, events: Vec<Event<RoomPosition>>) -> ObjectMetadata {
        ObjectMetadata {
            position: Timeline {
                initial: position,
                events,
            },
            gain_db: Timeline::fixed(0.0),
        }
    }

    fn linear(db: f64) -> f64 {
        if db.is_infinite() {
            0.0
        } else {
            libm::pow(10.0, db / 20.0)
        }
    }

    /// 按 ADR-0002 第 5 条逐采样求输入增益轨迹，与排块代码相互独立。
    fn reference_gain(timeline: &Timeline<f64>, len: u64) -> Vec<f64> {
        let mut out = Vec::new();
        let mut ramp: Option<(u64, f64, f64, u64)> = None;
        let mut held = linear(timeline.initial);
        let mut events = timeline.events.iter().peekable();
        for sample in 0..len {
            let mut current = match ramp {
                Some((start, from, to, duration)) => {
                    let done = sample.saturating_sub(start).min(duration) as f64;
                    from + (to - from) * done / duration as f64
                }
                None => held,
            };
            while let Some(event) = events.next_if(|event| event.sample == sample) {
                let target = linear(event.target);
                if event.duration == 0 {
                    held = target;
                    ramp = None;
                    current = target;
                } else {
                    ramp = Some((sample, current, target, event.duration));
                }
            }
            out.push(current);
        }
        out
    }

    fn reference_position(timeline: &Timeline<RoomPosition>, len: u64) -> Vec<ObjectPosition> {
        let mut current = position_code(timeline.initial).expect("初值在网格上");
        let mut events = timeline.events.iter().peekable();
        (0..len)
            .map(|sample| {
                while let Some(event) = events.next_if(|event| event.sample == sample) {
                    current = position_code(event.target).expect("目标在网格上");
                }
                current
            })
            .collect()
    }

    /// 按选定的步数约定模拟渲染器的增益渐变（`TS103448:v1.1.1:5.5`），返回输入采样 `[0, len)` 的增益和位置。
    /// 块在渐变时改变位置会让渲染器在扬声器增益之间插值，这里直接判为失败。
    fn render(
        schedule: &ObjectSchedule,
        object: usize,
        ramps: GainRamps,
        len: u64,
    ) -> (Vec<f64>, Vec<ObjectPosition>) {
        render_from(schedule, object, ramps, len, 0)
    }

    fn render_from(
        schedule: &ObjectSchedule,
        object: usize,
        ramps: GainRamps,
        len: u64,
        first_frame: u64,
    ) -> (Vec<f64>, Vec<ObjectPosition>) {
        assert!(
            schedule.frame(first_frame).is_independent(),
            "冷启动需要独立帧"
        );
        let mut gain = 0.0;
        let mut delta = 0.0;
        let mut remaining = 0_u32;
        let mut position: Option<ObjectPosition> = None;
        let mut gains = Vec::new();
        let mut positions = Vec::new();
        let frames = len.div_ceil(2048).saturating_add(1);
        for k in first_frame..=frames {
            let frame = schedule.frame(k);
            let start = frame_start(k);
            for u in 0..2048_i64 {
                let sample = start.saturating_add(u);
                let block = frame
                    .blocks()
                    .iter()
                    .zip(frame.block_samples())
                    .find(|&(_, sample)| i64::from(sample) == u)
                    .map(|(block, _)| block);
                if let Some(block) = block {
                    let properties = *block.objects().get(object).expect("对象在块内");
                    let duration = u32::from(block.ramp_duration());
                    let steps = match ramps {
                        GainRamps::RSteps => duration.max(1),
                        GainRamps::Reject | GainRamps::RPlusOneSteps => duration.saturating_add(1),
                    };
                    assert!(
                        duration == 0 || position.is_none_or(|p| p == properties.position),
                        "第 {k} 帧 u = {u} 的渐变块改变了位置"
                    );
                    delta = (properties.gain.linear() - gain) / f64::from(steps);
                    remaining = steps;
                    position = Some(properties.position);
                }
                if remaining > 0 {
                    gain += delta;
                    remaining = remaining.saturating_sub(1);
                }
                if (0..i64::try_from(len).expect("长度")).contains(&sample) {
                    gains.push(gain);
                    positions.push(position.expect("第 0 帧起就有块"));
                }
            }
        }
        (gains, positions)
    }

    /// 排块并逐采样核对渲染结果与输入轨迹。
    fn assert_renders(objects: &[ObjectMetadata], ramps: GainRamps, len: u64) -> ObjectSchedule {
        let schedule = ObjectSchedule::new(objects, ramps).expect("应能排块");
        for (index, metadata) in objects.iter().enumerate() {
            let (gains, positions) = render(&schedule, index, ramps, len);
            let expected = reference_gain(&metadata.gain_db, len);
            for (sample, (got, want)) in gains.iter().zip(&expected).enumerate() {
                assert!(
                    (got - want).abs() <= 1e-9,
                    "对象 {index} 采样 {sample}：渲染 {got}，输入 {want}"
                );
            }
            assert_eq!(positions, reference_position(&metadata.position, len));
        }
        schedule
    }

    /// 一帧的块：帧内采样、过渡时长和各对象的增益 dB（静音为 `None`）。
    fn layout(frame: &OamdFrame) -> Vec<(u16, u16, Vec<Option<i8>>)> {
        frame
            .blocks()
            .iter()
            .zip(frame.block_samples())
            .map(|(block, u)| {
                let gains = block.objects().iter().map(|o| o.gain.db()).collect();
                (u, block.ramp_duration(), gains)
            })
            .collect()
    }

    fn issue(result: Result<ObjectSchedule>) -> (usize, u64, MetadataIssue) {
        match result {
            Err(Error::Metadata {
                object,
                sample,
                issue,
            }) => (object, sample, issue),
            other => panic!("应返回元数据错误，实际为 {other:?}"),
        }
    }

    #[test]
    fn positions_map_to_the_ac4_room() {
        let code = |position| position_code(position).map(|p| (p.x(), p.y(), p.z()));
        assert_eq!(code(at(0.0, 1.0, 0.0)), Some((31, 0, 0))); // 前墙中心
        assert_eq!(code(at(0.0, -1.0, 0.0)), Some((31, 62, 0))); // 后墙中心
        assert_eq!(code(LEFT_FRONT), Some((0, 0, 0)));
        assert_eq!(code(RIGHT_FRONT), Some((62, 0, 0)));
        assert_eq!(code(at(-16.0 / 31.0, 1.0, 0.0)), Some((15, 0, 0)));
        assert_eq!(code(at(0.0, 1.0, -1.0)), Some((31, 0, -15)));
        assert_eq!(code(at(0.0, 1.0, 1.0 / 15.0)), Some((31, 0, 1)));
        assert_eq!(code(at(0.01, 1.0, 0.0)), None);
        assert_eq!(code(at(1.05, 1.0, 0.0)), None);
        assert_eq!(code(at(f64::NAN, 1.0, 0.0)), None);
    }

    #[test]
    fn gains_map_to_whole_decibels() {
        assert_eq!(gain_code(SILENT), Some(ObjectGain::SILENT));
        assert_eq!(gain_code(0.0), Some(ObjectGain::UNITY));
        assert_eq!(gain_code(-49.0).and_then(ObjectGain::db), Some(-49));
        assert_eq!(gain_code(15.0).and_then(ObjectGain::db), Some(15));
        for off_grid in [0.5, -50.0, 16.0, f64::INFINITY, f64::NAN] {
            assert_eq!(gain_code(off_grid), None, "{off_grid}");
        }
        assert_eq!(gain_from_linear(0.1).and_then(ObjectGain::db), Some(-20));
        assert_eq!(gain_from_linear(0.0), Some(ObjectGain::SILENT));
        assert_eq!(gain_from_linear(0.5), None);
    }

    #[test]
    fn empty_event_lists_hold_the_initial_values() {
        let objects = [object(-6.0, vec![]), object(SILENT, vec![])];
        let schedule = assert_renders(&objects, GainRamps::Reject, 10_000);
        for k in [0, 1, 7] {
            assert_eq!(layout(&schedule.frame(k)), [(0, 0, vec![Some(-6), None])]);
        }
    }

    /// ADR-0002「上游分块」：上游每 480 个采样更新一次，两帧都在偏移 0 的网格上。
    #[test]
    fn upstream_updates_every_480_samples_share_offset_zero() {
        let events: Vec<Event<f64>> = (0..9)
            .map(|i| jump(480 * i, if i % 2 == 0 { -6.0 } else { 0.0 }))
            .collect();
        let schedule = assert_renders(&[object(0.0, events)], GainRamps::Reject, 4600);
        let first: Vec<u16> = layout(&schedule.frame(1)).iter().map(|b| b.0).collect();
        assert_eq!(first, [0, 480, 960, 1440, 1920]);
        let second: Vec<u16> = layout(&schedule.frame(2)).iter().map(|b| b.0).collect();
        assert_eq!(second, [0, 352, 832, 1312, 1792]);
        assert_eq!(schedule.frame(2).sample_offset(), 0);
    }

    /// ADR-0002「共享时序」：采样 64 和 65 的跳变不能共用一份定时数据，64 和 96 可以。
    #[test]
    fn shared_timing_needs_a_common_grid() {
        let objects = |second: u64| {
            [
                object(0.0, vec![jump(64, -6.0)]),
                object(0.0, vec![jump(second, -6.0)]),
            ]
        };
        assert_eq!(
            issue(ObjectSchedule::new(&objects(65), GainRamps::Reject)),
            (1, 65, MetadataIssue::UpdateOffGrid)
        );
        let schedule = assert_renders(&objects(96), GainRamps::Reject, 3000);
        let blocks = layout(&schedule.frame(1));
        assert_eq!(
            blocks,
            [
                (0, 0, vec![Some(0), Some(0)]),
                (64, 0, vec![Some(-6), Some(0)]),
                (96, 0, vec![Some(-6), Some(-6)]),
            ]
        );
    }

    /// ADR-0004 后续验收：计入第 0 块后恰需 7 块可以排出，8 块拒绝。
    #[test]
    fn seven_blocks_fit_and_eight_are_rejected() {
        let toggles = |count: u64| -> Vec<Event<f64>> {
            (1..=count)
                .map(|i| jump(32 * i, if i % 2 == 0 { 0.0 } else { -6.0 }))
                .collect()
        };
        let schedule = assert_renders(&[object(0.0, toggles(6))], GainRamps::Reject, 3000);
        assert_eq!(schedule.frame(1).blocks().len(), 7);
        assert_eq!(
            issue(ObjectSchedule::new(
                &[object(0.0, toggles(7))],
                GainRamps::Reject
            )),
            (0, 224, MetadataIssue::TooManyBlocks)
        );
    }

    /// ADR-0002「输入时间线」：采样 0 起从 0 渐变到 1、时长 4，采样 0、2、4 取 0、0.5、1。
    #[test]
    fn ramp_from_zero_reaches_half_way_at_sample_two() {
        for ramps in [GainRamps::RPlusOneSteps, GainRamps::RSteps] {
            let objects = [object(SILENT, vec![ramp(0, 4, 0.0)])];
            let schedule = assert_renders(&objects, ramps, 3000);
            let (gains, _) = render(&schedule, 0, ramps, 5);
            for (sample, want) in [(0, 0.0), (2, 0.5), (4, 1.0)] {
                let got = *gains.get(sample).expect("采样在范围内");
                assert!((got - want).abs() < 1e-12, "{ramps:?} 采样 {sample}");
            }
            // 输入采样 0 位于第 1 帧的 u = 0，渐变块在 u = 1，第 0 帧整帧是预卷。
            let duration = if ramps == GainRamps::RSteps { 4 } else { 3 };
            assert_eq!(layout(&schedule.frame(1)), [(1, duration, vec![Some(0)])]);
            assert_eq!(layout(&schedule.frame(0)), [(0, 0, vec![None])]);
        }
    }

    /// ADR-0004 第 6 条的起播例：初值 −6 dB 与 −12 dB，都从采样 0 起以 4 个采样渐入 0 dB。
    #[test]
    fn ramps_from_different_initial_values_start_after_the_preroll() {
        for (ramps, duration) in [(GainRamps::RPlusOneSteps, 3), (GainRamps::RSteps, 4)] {
            let objects = [
                object(-6.0, vec![ramp(0, 4, 0.0)]),
                object(-12.0, vec![ramp(0, 4, 0.0)]),
            ];
            let schedule = assert_renders(&objects, ramps, 3000);
            assert_eq!(
                layout(&schedule.frame(0)),
                [(0, 0, vec![Some(-6), Some(-12)])]
            );
            assert_eq!(
                layout(&schedule.frame(1)),
                [(1, duration, vec![Some(0), Some(0)])]
            );
            assert_eq!(schedule.frame(1).sample_offset(), 1);
        }
    }

    /// ADR-0004 第 6 条的拆块例：两路静音在采样 63 起渐入 0 dB，时长 32 和 320。
    #[test]
    fn longer_ramp_is_split_at_an_exact_intermediate_gain() {
        for (ramps, durations) in [
            (GainRamps::RPlusOneSteps, [31, 287]),
            (GainRamps::RSteps, [32, 288]),
        ] {
            let objects = [
                object(SILENT, vec![ramp(63, 32, 0.0)]),
                object(SILENT, vec![ramp(63, 320, 0.0)]),
            ];
            let schedule = assert_renders(&objects, ramps, 3000);
            let [first, second] = durations;
            assert_eq!(
                layout(&schedule.frame(1)),
                [
                    (0, 0, vec![None, None]),
                    (64, first, vec![Some(0), Some(-20)]),
                    (96, second, vec![Some(0), Some(0)]),
                ],
                "{ramps:?}"
            );
        }
        // 中间值不可编码时拒绝：第二路改为 321 个采样。
        let objects = [
            object(SILENT, vec![ramp(63, 32, 0.0)]),
            object(SILENT, vec![ramp(63, 321, 0.0)]),
        ];
        assert_eq!(
            issue(ObjectSchedule::new(&objects, GainRamps::RPlusOneSteps)),
            (1, 63, MetadataIssue::TrajectoryNotRepresentable)
        );
    }

    #[test]
    fn ramps_continue_across_frames_with_the_remaining_steps() {
        for ramps in [GainRamps::RPlusOneSteps, GainRamps::RSteps] {
            let objects = [object(SILENT, vec![ramp(1999, 600, -6.0)])];
            let schedule = assert_renders(&objects, ramps, 5000);
            // 第 1 帧在 u = 2000 起步，最后一步在 2599；第 2 帧第 0 块在输入 2048 按剩余 552 步续写。
            let steps = |remaining: u16| {
                if ramps == GainRamps::RSteps {
                    remaining
                } else {
                    remaining - 1
                }
            };
            assert_eq!(
                layout(&schedule.frame(1)),
                [(16, 0, vec![None]), (2000, steps(600), vec![Some(-6)])]
            );
            assert_eq!(
                layout(&schedule.frame(2)),
                [(0, steps(552), vec![Some(-6)])]
            );
            assert_eq!(layout(&schedule.frame(3)), [(0, 0, vec![Some(-6)])]);
        }
    }

    #[test]
    fn seeking_a_cross_frame_ramp_recovers_its_distinct_starting_gain() {
        for ramps in [GainRamps::RPlusOneSteps, GainRamps::RSteps] {
            for db in [-6.0, -12.0] {
                let metadata = object(db, vec![ramp(6142, 2047, 0.0)]);
                let schedule =
                    ObjectSchedule::new(core::slice::from_ref(&metadata), ramps).unwrap();
                let access: Vec<_> = (0..=5)
                    .map(|k| schedule.frame(k).is_independent())
                    .collect();
                assert_eq!(access, [true, true, true, false, false, true]);
                let expected = reference_gain(&metadata.gain_db, 9000);
                // 第 4 帧只给终值和剩余步数。其前的最近入口是第 2 帧，下一入口是第 5 帧。
                for entry in [2, 5] {
                    let (actual, _) = render_from(&schedule, 0, ramps, 9000, entry);
                    let start = usize::try_from(frame_start(entry)).unwrap();
                    let reference = expected.get(start..).unwrap();
                    assert_eq!(actual.len(), reference.len());
                    assert!(
                        actual
                            .iter()
                            .zip(reference)
                            .all(|(a, b)| (a - b).abs() < 1e-9)
                    );
                }
            }
        }
    }

    #[test]
    fn jump_then_ramp_needs_adjacent_samples() {
        let objects = |sample| {
            [object(
                0.0,
                vec![jump(sample, SILENT), ramp(sample, 64, 0.0)],
            )]
        };
        // 帧内相邻的两个采样不能共用网格。
        assert_eq!(
            issue(ObjectSchedule::new(&objects(100), GainRamps::RSteps)),
            (0, 100, MetadataIssue::UpdateOffGrid)
        );
        // 跳变在帧内最后一个采样、渐变从下一帧第一个采样起步时可以排出。
        let schedule = assert_renders(&objects(2047), GainRamps::RSteps, 5000);
        assert_eq!(
            layout(&schedule.frame(1)),
            [(31, 0, vec![Some(0)]), (2047, 0, vec![None])]
        );
        assert_eq!(layout(&schedule.frame(2)), [(0, 64, vec![Some(0)])]);
    }

    #[test]
    fn interrupted_ramps_keep_their_slope_until_the_next_event() {
        let objects = [object(SILENT, vec![ramp(99, 100, 0.0), jump(132, -6.0)])];
        let schedule = assert_renders(&objects, GainRamps::RPlusOneSteps, 3000);
        assert_eq!(
            layout(&schedule.frame(1)),
            [
                (4, 0, vec![None]),
                (100, 99, vec![Some(0)]),
                (132, 0, vec![Some(-6)])
            ]
        );
        // 渐变途中改发新目标：新渐变从当时的插值出发。
        let objects = [object(
            SILENT,
            vec![ramp(99, 200, 0.0), ramp(131, 64, -20.0)],
        )];
        assert_renders(&objects, GainRamps::RSteps, 3000);
    }

    #[test]
    fn a_jump_cannot_interrupt_another_objects_ramp() {
        let objects = [
            object(SILENT, vec![ramp(63, 320, 0.0)]),
            object(0.0, vec![jump(128, -6.0)]),
        ];
        assert_eq!(
            issue(ObjectSchedule::new(&objects, GainRamps::RPlusOneSteps)),
            (0, 63, MetadataIssue::TrajectoryNotRepresentable)
        );
    }

    #[test]
    fn an_earlier_event_can_cancel_an_off_grid_split() {
        for ramps in [GainRamps::RSteps, GainRamps::RPlusOneSteps] {
            let objects =
                [50, 500].map(|d| object(SILENT, vec![ramp(63, d, 0.0), jump(96, SILENT)]));
            let schedule = assert_renders(&objects, ramps, 2100);
            let frame = schedule.frame(1);
            assert_eq!(frame.block_samples().collect::<Vec<_>>(), [0, 64, 96]);
            assert_eq!(
                layout(&frame).get(1).map(|block| &block.2),
                Some(&vec![Some(0), Some(-20)])
            );

            let uninterrupted = [50, 500].map(|d| object(SILENT, vec![ramp(63, d, 0.0)]));
            assert_eq!(
                issue(ObjectSchedule::new(&uninterrupted, ramps)),
                (1, 63, MetadataIssue::TrajectoryNotRepresentable)
            );
        }
    }

    #[test]
    fn restating_a_natural_endpoint_preserves_the_schedule() {
        for ramps in [GainRamps::RSteps, GainRamps::RPlusOneSteps] {
            let original = object(SILENT, vec![ramp(63, 50, 0.0)]);
            let mut restated = original.clone();
            restated
                .gain_db
                .events
                .extend([jump(113, -6.0), jump(113, 0.0)]);
            let expected = assert_renders(&[original], ramps, 2100);
            let observed = assert_renders(&[restated], ramps, 2100);
            assert_eq!(expected.frame(1), observed.frame(1));
            assert_eq!(
                observed.check_events_within(113),
                Err(Error::Metadata {
                    object: 0,
                    sample: 113,
                    issue: MetadataIssue::EventAfterInput
                })
            );
        }
    }

    #[test]
    fn the_duration_limit_applies_before_splitting_or_coalescing_events() {
        for ramps in [GainRamps::RSteps, GainRamps::RPlusOneSteps] {
            let mut objects = [224, 2240].map(|d| object(SILENT, vec![ramp(1999, d, 0.0)]));
            let expected = (1, 1999, MetadataIssue::RampTooLong);
            assert_eq!(issue(ObjectSchedule::new(&objects, ramps)), expected);
            objects[1].gain_db.events.push(jump(1999, SILENT));
            assert_eq!(issue(ObjectSchedule::new(&objects, ramps)), expected);
        }
    }

    #[test]
    fn position_jumps_use_zero_ramp_blocks() {
        let objects = [moving(LEFT_FRONT, vec![jump(18_944, RIGHT_FRONT)])];
        let schedule = assert_renders(&objects, GainRamps::Reject, 25_000);
        // 输入 18944 = 9 × 2048 + 512，位于第 10 帧的 u = 512。
        let frame = schedule.frame(10);
        assert_eq!(frame.blocks().len(), 2);
        let moved = frame.blocks().get(1).expect("跳变块");
        assert_eq!(moved.block_offset_factor(), 16);
        assert_eq!(moved.ramp_duration(), 0);
        assert_eq!(
            moved.objects().first().map(|o| o.position),
            position_code(RIGHT_FRONT)
        );
    }

    #[test]
    fn unsupported_inputs_are_rejected_before_encoding() {
        let ramped = moving(LEFT_FRONT, vec![ramp(100, 512, RIGHT_FRONT)]);
        assert_eq!(
            issue(ObjectSchedule::new(&[ramped], GainRamps::RSteps)),
            (0, 100, MetadataIssue::PositionTransition)
        );
        assert_eq!(
            issue(ObjectSchedule::new(
                &[object(0.0, vec![ramp(5, 4, -6.0)])],
                GainRamps::Reject
            )),
            (0, 5, MetadataIssue::GainTransition)
        );
        assert_eq!(
            issue(ObjectSchedule::new(
                &[object(0.0, vec![jump(9, -6.5)])],
                GainRamps::Reject
            )),
            (0, 9, MetadataIssue::GainOffGrid)
        );
        assert_eq!(
            issue(ObjectSchedule::new(
                &[object(0.25, vec![])],
                GainRamps::Reject
            )),
            (0, 0, MetadataIssue::GainOffGrid)
        );
        let off_grid = moving(LEFT_FRONT, vec![jump(7, at(0.01, 1.0, 0.0))]);
        assert_eq!(
            issue(ObjectSchedule::new(&[off_grid], GainRamps::Reject)),
            (0, 7, MetadataIssue::PositionOffGrid)
        );
        assert_eq!(
            issue(ObjectSchedule::new(
                &[object(0.0, vec![jump(64, -6.0), jump(32, 0.0)])],
                GainRamps::Reject
            )),
            (0, 32, MetadataIssue::EventsOutOfOrder)
        );
        let objects = [
            object(0.0, vec![]),
            object(0.0, vec![]),
            object(0.0, vec![]),
        ];
        assert_eq!(
            ObjectSchedule::new(&objects, GainRamps::Reject),
            Err(Error::UnsupportedObjectCount { objects: 3, max: 2 })
        );
        assert_eq!(
            ObjectSchedule::new(&[], GainRamps::Reject),
            Err(Error::UnsupportedObjectCount { objects: 0, max: 2 })
        );
    }

    #[test]
    fn single_block_ramp_lengths_follow_the_step_convention() {
        let make = |duration| [object(SILENT, vec![ramp(31, duration, 0.0)])];
        assert_renders(&make(2048), GainRamps::RPlusOneSteps, 5000);
        assert_eq!(
            issue(ObjectSchedule::new(&make(2049), GainRamps::RPlusOneSteps)),
            (0, 31, MetadataIssue::RampTooLong)
        );
        assert_renders(&make(2047), GainRamps::RSteps, 5000);
        assert_eq!(
            issue(ObjectSchedule::new(&make(2048), GainRamps::RSteps)),
            (0, 31, MetadataIssue::RampTooLong)
        );
    }

    #[test]
    fn events_must_start_within_the_input() {
        let schedule =
            ObjectSchedule::new(&[object(0.0, vec![jump(4096, -6.0)])], GainRamps::Reject)
                .expect("应能排块");
        assert!(schedule.check_events_within(4097).is_ok());
        assert_eq!(
            schedule.check_events_within(4096),
            Err(Error::Metadata {
                object: 0,
                sample: 4096,
                issue: MetadataIssue::EventAfterInput
            })
        );
    }

    /// A-JOC 最多 15 个对象，排块与对象数无关；直接对象的入口仍只接受 1 或 2 个。
    #[cfg(all(feature = "spec-tables", feature = "ajoc-tables"))]
    #[test]
    fn the_object_limit_is_set_by_the_caller() {
        let objects: Vec<_> = (0..16).map(|_| object(0.0, Vec::new())).collect();
        let take = |count: usize| objects.get(..count).expect("最多 16 个");
        assert_eq!(
            ObjectSchedule::new(take(3), GainRamps::Reject).map(|_| ()),
            Err(Error::UnsupportedObjectCount { objects: 3, max: 2 })
        );
        assert!(ObjectSchedule::with_object_limit(take(15), GainRamps::Reject, 15).is_ok());
        assert_eq!(
            ObjectSchedule::with_object_limit(take(16), GainRamps::Reject, 15).map(|_| ()),
            Err(Error::UnsupportedObjectCount {
                objects: 16,
                max: 15
            })
        );
    }

    /// 输入轨迹与按 OAMD 回放的结果逐采样相同，三个对象同时渐变、跳变和改变位置。
    #[cfg(all(feature = "spec-tables", feature = "ajoc-tables"))]
    #[test]
    fn the_trajectory_matches_the_oamd_playback() {
        let objects = [
            object(SILENT, vec![ramp(63, 32, 0.0)]),
            object(-6.0, vec![ramp(63, 32, -12.0), jump(4000, 0.0)]),
            moving(LEFT_FRONT, vec![jump(1312, RIGHT_FRONT)]),
        ];
        let len = 6000;
        let schedule = ObjectSchedule::with_object_limit(&objects, GainRamps::RPlusOneSteps, 15)
            .expect("应能排块");
        for (index, metadata) in objects.iter().enumerate() {
            let (gains, positions) = render(&schedule, index, GainRamps::RPlusOneSteps, len);
            let reference = reference_gain(&metadata.gain_db, len);
            for (sample, ((gain, position), want)) in
                gains.iter().zip(&positions).zip(&reference).enumerate()
            {
                let coordinate = i64::try_from(sample).expect("采样序号");
                let (value, at) = schedule.trajectory(index, coordinate).expect("对象存在");
                assert!((value - gain).abs() <= 1e-9 && (value - want).abs() <= 1e-9);
                assert_eq!(at, *position, "对象 {index} 采样 {sample}");
            }
            // 首个采样之前取初值。
            let (before, _) = schedule.trajectory(index, -1).expect("对象存在");
            assert_eq!(Some(&before), reference.first());
        }
        assert_eq!(schedule.trajectory(3, 0), None);
    }
}
