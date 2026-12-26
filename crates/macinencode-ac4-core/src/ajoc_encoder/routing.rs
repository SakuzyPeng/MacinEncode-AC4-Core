//! 在固定布局内分配空闲核心列。约束和得分是编码端的工程选择，见 ADR-0021。
//! 一个对象只增加一条同层辅助路径，先收回旧路径，再允许改派。保持各对象的总功率。

use super::Signal;
use crate::downmix::{pan, targets};
use crate::frame::{AJOC_PARAMETER_BANDS, AjocBands};
use crate::mdct::{LONG_BLOCK_LINES, LongFrameMdct};
use crate::qmf::QMF_SUBBANDS;
use crate::rate::RateControl;
use crate::scene::ObjectSchedule;

const BLOCK: i64 = LONG_BLOCK_LINES as i64;
const MAX_WEIGHT: f64 = 0.125;
const RAMP_STEP: f64 = MAX_WEIGHT / 2.0;
const MAX_DISTANCE: f64 = 0.625;
const _: () = assert!(LONG_BLOCK_LINES.is_multiple_of(QMF_SUBBANDS));

/// 动态核心的对象分配方式，独立于路数与参数带数。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AjocRouting {
    /// 按对象原始坐标做点声源下混。保持原有五路输出。
    #[default]
    Fixed,
    /// 对方向接近、频带重叠且未完全相关的对象，利用同层空闲列辅助分离。
    Adaptive,
}

/// 一次编码中已实际采用的辅助分配。数值只描述写入核心前的声像变化。
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct RoutingReport {
    /// 至少一个有声对象使用辅助列的输入块数。
    pub blocks: u64,
    /// 辅助列被有声对象使用的对象块总数。
    pub object_blocks: u64,
    /// 分配给其他列的最大功率份额。
    pub peak_leakage: f64,
    /// 按各列功率加权的声像目标重心最大移动距离。
    pub peak_shift: f64,
}

#[derive(Clone, Copy, Default, Debug)]
struct Path {
    channel: Option<usize>,
    from: f64,
    to: f64,
}

impl Path {
    fn advance(self, assignment: Option<usize>, initial: bool) -> Self {
        let old = self.channel.filter(|_| self.to > 0.0);
        let target = if assignment.is_some() && (old.is_none() || old == assignment) {
            MAX_WEIGHT
        } else {
            0.0
        };
        let from = if initial { target } else { self.to };
        let to = target.clamp(from - RAMP_STEP, from + RAMP_STEP);
        Self {
            channel: old.or(assignment).filter(|_| from + to > 0.0),
            from,
            to,
        }
    }

    fn weight(self, offset: usize) -> f64 {
        let progress = (offset.saturating_add(1) as f64) / LONG_BLOCK_LINES as f64;
        self.from + (self.to - self.from) * progress
    }
}

struct Source<const N: usize> {
    pan: [f64; N],
    power: f64,
    stable: bool,
}

fn dot(a: &[f64], b: &[f64]) -> f64 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

#[derive(Clone, Copy)]
struct Profile {
    bands: [f64; AJOC_PARAMETER_BANDS],
    lines: f64,
}

fn energy_profile(mdct: &LongFrameMdct, signal: &Signal, bands: AjocBands) -> Profile {
    let mut powers = [0.0; AJOC_PARAMETER_BANDS];
    let lines = mdct.forward(&signal.block());
    let (groups, _) = lines.as_chunks::<{ LONG_BLOCK_LINES / QMF_SUBBANDS }>();
    for (group, band) in groups.iter().zip(bands.subband_bands()) {
        *powers.get_mut(usize::from(band)).expect("表 28 的带号") += dot(group, group);
    }
    let total = powers.iter().sum::<f64>();
    // 谱线功率的参与率。对高斯噪声用四阶矩系数 3 估计活跃线数。
    // 这只作分配前的成本筛选，帧长仍由实际写入决定。
    let fourth: f64 = lines.iter().map(|x| x * x * x * x).sum();
    if total > 0.0 && fourth > 0.0 {
        Profile {
            bands: powers.map(|power| libm::sqrt(power / total)),
            lines: (3.0 * total * total / fourth).min(LONG_BLOCK_LINES as f64),
        }
    } else {
        Profile {
            bands: powers,
            lines: 0.0,
        }
    }
}

fn centroid<const N: usize>(pan: &[f64; N]) -> [f64; 3] {
    let mut result = [0.0; 3];
    for (&gain, target) in pan.iter().zip(targets::<N>()) {
        for (out, &val) in result.iter_mut().zip(target) {
            *out += gain * gain * val;
        }
    }
    result
}

fn distance(a: &[f64; 3], b: &[f64; 3]) -> f64 {
    libm::sqrt(a.iter().zip(b).map(|(x, y)| (x - y) * (x - y)).sum())
}

/// 判定与另一对象的方向、活动和频带是否重叠。两个完全相关或反相的信号应保持原来叠加的关系。
fn collisions<const N: usize>(
    sources: &[Source<N>],
    signals: &[Signal],
    mdct: &LongFrameMdct,
    bands: AjocBands,
    bits_per_channel: f64,
) -> Vec<f64> {
    let mut profiles = vec![None; sources.len()];
    let mut score = vec![0.0_f64; sources.len()];
    let mut coherent = vec![false; sources.len()];
    for (i, first) in sources.iter().enumerate() {
        if !first.stable || first.power == 0.0 {
            continue;
        }
        for (j, second) in sources.iter().enumerate().take(i) {
            if !second.stable || second.power == 0.0 || dot(&first.pan, &second.pan) < 0.95 {
                continue;
            }
            let a = signals.get(i).expect("对象序号");
            let b = signals.get(j).expect("对象序号");
            let xy = dot(a.current.as_slice(), b.current.as_slice());
            let norm = first.power * second.power;
            if xy * xy >= 0.98 * norm {
                for obj in [i, j] {
                    *coherent.get_mut(obj).expect("对象序号") = true;
                }
                continue;
            }
            let mut profile = |k: usize, signal: &Signal| {
                *profiles
                    .get_mut(k)
                    .expect("对象序号")
                    .get_or_insert_with(|| energy_profile(mdct, signal, bands))
            };
            let (left, right) = (profile(i, a), profile(j, b));
            // 宽带信号扩成更多列可能损失核心精度。在预计不足 1.5 bit/活跃线时保留原分配。
            if 1.5 * left.lines.max(right.lines) > bits_per_channel {
                continue;
            }
            let overlap = dot(&left.bands, &right.bands);
            if overlap >= 0.2 {
                for obj in [i, j] {
                    let value = score.get_mut(obj).expect("对象序号");
                    *value = (*value).max(overlap);
                }
            }
        }
    }
    for (value, keep) in score.iter_mut().zip(coherent) {
        if keep {
            *value = 0.0;
        }
    }
    score
}

#[derive(Debug)]
pub(super) struct Router<const N: usize> {
    previous: Vec<Path>,
    paths: Vec<Path>,
    start: i64,
    last_transition: Option<i64>,
    frame_bits: f64,
    pub(super) report: RoutingReport,
}

impl<const N: usize> Router<N> {
    pub(super) fn new(objects: usize, rate: RateControl) -> Self {
        Self {
            previous: vec![Path::default(); objects],
            paths: vec![Path::default(); objects],
            start: 0,
            last_transition: None,
            frame_bits: match rate {
                RateControl::Fixed => f64::INFINITY,
                RateControl::Constant(bitrate) => {
                    f64::from(bitrate.bit_rate()) * LONG_BLOCK_LINES as f64
                        / f64::from(crate::SAMPLE_RATE)
                }
            },
            report: RoutingReport::default(),
        }
    }

    pub(super) fn assign(
        &mut self,
        schedule: &ObjectSchedule,
        signals: &[Signal],
        start: i64,
        mdct: &LongFrameMdct,
        bands: AjocBands,
    ) {
        self.start = start;
        core::mem::swap(&mut self.previous, &mut self.paths);
        // 只需元数据前视。两块内将有位置改变时先撤回路径，以免把辅助列拖到另一侧。
        let until = start.saturating_add(3 * BLOCK - 1);
        let mut occupied = [false; N];
        let sources: Vec<_> = schedule
            .window_properties(start, until)
            .zip(signals)
            .map(|((mut positions, _), s)| {
                let position = positions.next().expect("初始位置");
                let pan = pan::<N>(position);
                let power = dot(s.current.as_slice(), s.current.as_slice());
                let mut stable = true;
                let mut reserve = |p: [f64; N]| {
                    if power > 0.0 {
                        for (used, v) in occupied.iter_mut().zip(p) {
                            *used |= v != 0.0;
                        }
                    }
                };
                reserve(pan);
                for moved in positions {
                    stable = false;
                    reserve(crate::downmix::pan(moved));
                }
                Source { pan, power, stable }
            })
            .collect();
        let busy = occupied.iter().filter(|&&b| b).count();
        let channels = busy.saturating_add(2).min(N);
        let scores = if busy == N {
            vec![0.0; sources.len()]
        } else {
            collisions(
                &sources,
                signals,
                mdct,
                bands,
                self.frame_bits / channels as f64,
            )
        };
        let mut order: Vec<_> = scores
            .iter()
            .copied()
            .enumerate()
            .filter(|(_, s)| *s > 0.0)
            .collect();
        // 先保留仍合格的路径，按重叠度和输入次序稳定分配。收回中的列不会立即复用。
        let mut reserved = [None; N];
        for (i, path) in self.previous.iter().enumerate() {
            if let Some(k) = path.channel.filter(|_| path.to > 0.0) {
                *reserved.get_mut(k).expect("辅助列") = Some(i);
            }
        }
        order.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        let mut chosen = vec![None; sources.len()];
        for (i, _) in order {
            let source = sources.get(i).expect("对象序号");
            let center = centroid(&source.pan);
            let old = self.previous.get(i).expect("对象序号").channel;
            let next = targets::<N>()
                .iter()
                .enumerate()
                .filter_map(|(q, p)| {
                    let holder = reserved.get(q).copied().flatten();
                    let d = distance(&center, p);
                    if *occupied.get(q)?
                        || holder.is_some_and(|o| o != i)
                        || (center.last()? - p.last()?).abs() > 1e-12
                        || d > MAX_DISTANCE
                    {
                        return None;
                    }
                    Some((q, old != Some(q), d))
                })
                .min_by(|a, b| a.1.cmp(&b.1).then(a.2.total_cmp(&b.2)).then(a.0.cmp(&b.0)));
            if let Some((q, _, _)) = next {
                *chosen.get_mut(i).expect("对象序号") = Some(q);
                *reserved.get_mut(q).expect("辅助列") = Some(i);
            }
        }
        let mut active = false;
        for (((path, old), assignment), source) in self
            .paths
            .iter_mut()
            .zip(&self.previous)
            .zip(chosen)
            .zip(sources)
        {
            *path = old.advance(assignment, start == 0);
            if path.from != path.to {
                self.last_transition = Some(start.saturating_add(BLOCK - 1));
            }
            if let Some(q) = path.channel.filter(|_| source.power > 0.0) {
                active = true;
                self.report.object_blocks = self.report.object_blocks.saturating_add(1);
                let peak = path.from.max(path.to);
                let power = peak * peak;
                let p = targets::<N>().get(q).expect("辅助列");
                let delta = distance(&centroid(&source.pan), p);
                self.report.peak_shift = self.report.peak_shift.max(power * delta);
                self.report.peak_leakage = self.report.peak_leakage.max(power);
            }
        }
        self.report.blocks = self.report.blocks.saturating_add(u64::from(active));
    }

    /// 每帧参数窗向前覆盖 736+576 个采样，最多需要上一块的路由。
    pub(super) fn include(&self, object: usize, first: i64, last: i64, mask: &mut [bool; N]) {
        for (at, paths) in [
            (self.start.saturating_sub(BLOCK), &self.previous),
            (self.start, &self.paths),
        ] {
            if at <= last
                && at.saturating_add(BLOCK) > first
                && let Some(q) = paths.get(object).and_then(|p| p.channel)
            {
                *mask.get_mut(q).expect("辅助列") = true;
            }
        }
    }

    pub(super) fn steady(&self, first: i64) -> bool {
        self.last_transition.is_none_or(|last| last < first)
    }

    pub(super) fn distribute(&self, object: usize, offset: usize, gains: &mut [f64; N]) {
        let Some(path) = self.paths.get(object) else {
            return;
        };
        let Some(channel) = path.channel else {
            return;
        };
        let weight = path.weight(offset);
        let level = libm::sqrt(dot(gains, gains));
        let direct = libm::sqrt(1.0 - weight * weight);
        for value in gains.iter_mut() {
            *value *= direct;
        }
        *gains.get_mut(channel).expect("辅助列") = weight * level;
    }
}
