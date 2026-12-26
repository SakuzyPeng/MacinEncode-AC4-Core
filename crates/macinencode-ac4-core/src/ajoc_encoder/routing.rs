//! 在固定布局内分配空闲核心列。约束和得分是编码端的工程选择，见 ADR-0021。
//! 一个对象只增加一条同层辅助路径，先收回旧路径，再允许改派。保持各对象的总功率。

use super::Signal;
use crate::downmix::{pan, targets};
use crate::frame::{AJOC_PARAMETER_BANDS, AjocBands};
use crate::mdct::{LONG_BLOCK_LINES, LongFrameMdct};
use crate::qmf::QMF_SUBBANDS;
use crate::rate::RateControl;
use crate::scene::ObjectSchedule;
use crate::{Error, Result};

const BLOCK: i64 = LONG_BLOCK_LINES as i64;
const MAX_WEIGHT: f64 = 0.125;
const RAMP_STEP: f64 = MAX_WEIGHT / 2.0;
const MAX_DISTANCE: f64 = 0.625;
const ROUTING_WINDOW: usize = 512;
const _: () = assert!(LONG_BLOCK_LINES.is_multiple_of(ROUTING_WINDOW));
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
    /// 每 512 采样核对各列增益后测得的最大功率电平偏差，单位 dB。
    pub peak_level_error_db: f64,
    /// 相邻 512 采样检查点之间，辅助分配引入的功率份额变化的总变差距离。
    pub peak_step: f64,
}

impl RoutingReport {
    // M9-9 布局标定的冻结限值。当前 SIMPLE 与 A-SPX 的同布局门限相同。
    fn check<const N: usize>(&self, object: usize) -> Result<()> {
        let (level, step) = match N {
            5 => (0.30014, 0.00521),
            7 => (0.36204, 0.00522),
            9 => (0.36228, 0.00522),
            11 => (0.36228, 0.00526),
            _ => return Err(Error::UnsupportedAjocCoreChannels { channels: N }),
        };
        for (metric, value, limit) in [
            ("direction", self.peak_shift, 0.01032),
            ("leakage", self.peak_leakage, 0.02064),
            ("level", self.peak_level_error_db, level),
            ("motion", self.peak_step, step),
        ] {
            if !value.is_finite() || value > limit {
                return Err(Error::RoutingLimitExceeded { object, metric });
            }
        }
        Ok(())
    }

    /// 先逐对象判定，再进入求和。使用与实际写入相同的辅助分配，避免相反方向的偏移相互抵消。
    fn observe<const N: usize>(
        &mut self,
        object: usize,
        pan: &[f64; N],
        path: Path,
        channel: usize,
    ) -> Result<()> {
        let base = dot(pan, pan);
        let mut previous: Option<[f64; N]> = None;
        for index in 0..=LONG_BLOCK_LINES / ROUTING_WINDOW {
            let w = if index == 0 {
                path.from
            } else {
                path.weight(index.saturating_mul(ROUTING_WINDOW).saturating_sub(1))
            };
            let mut gains = *pan;
            divert(&mut gains, channel, w);
            let energy = dot(&gains, &gains);
            if !energy.is_finite() || energy <= 0.0 || !base.is_finite() || base <= 0.0 {
                return Err(Error::RoutingLimitExceeded {
                    object,
                    metric: "level",
                });
            }
            let mut diff = [0.0; N];
            let mut shift = [0.0; 3];
            for (((delta, &x), y), target) in
                diff.iter_mut().zip(pan).zip(gains).zip(targets::<N>())
            {
                *delta = y * y / energy - x * x / base;
                for (xyz, &v) in shift.iter_mut().zip(target) {
                    *xyz += *delta * v;
                }
            }
            self.peak_shift = self.peak_shift.max(libm::sqrt(dot(&shift, &shift)));
            self.peak_leakage = self
                .peak_leakage
                .max(diff.iter().map(|x| x.abs()).sum::<f64>() * 0.5);
            self.peak_level_error_db = self
                .peak_level_error_db
                .max(10.0 * libm::log10(energy / base).abs());
            if let Some(old) = previous {
                let step = diff
                    .iter()
                    .zip(old)
                    .map(|(x, y)| (*x - y).abs())
                    .sum::<f64>()
                    * 0.5;
                self.peak_step = self.peak_step.max(step);
            }
            previous = Some(diff);
        }
        self.check::<N>(object)
    }
}

fn divert<const N: usize>(gains: &mut [f64; N], channel: usize, weight: f64) {
    let level = libm::sqrt(dot(gains, gains));
    let direct = libm::sqrt(1.0 - weight * weight);
    for value in gains.iter_mut() {
        *value *= direct;
    }
    *gains.get_mut(channel).expect("辅助列") = weight * level;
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
    ) -> Result<()> {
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
        for (object, (((path, old), assignment), source)) in self
            .paths
            .iter_mut()
            .zip(&self.previous)
            .zip(chosen)
            .zip(sources)
            .enumerate()
        {
            *path = old.advance(assignment, start == 0);
            if path.from != path.to {
                self.last_transition = Some(start.saturating_add(BLOCK - 1));
            }
            if let Some(q) = path.channel.filter(|_| source.power > 0.0) {
                active = true;
                self.report.object_blocks = self.report.object_blocks.saturating_add(1);
                self.report.observe(object, &source.pan, *path, q)?;
            }
        }
        self.report.blocks = self.report.blocks.saturating_add(u64::from(active));
        Ok(())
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
        divert(gains, channel, path.weight(offset));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hard_limits_reject_excessive_motion_and_level_before_mixing() {
        let source = [0.0, 0.0, 1.0, 0.0, 0.0];
        let path = |from, to| Path {
            channel: Some(0),
            from,
            to,
        };
        let mut safe = RoutingReport::default();
        safe.observe(2, &source, path(0.0625, 0.125), 0).unwrap();
        assert!(safe.peak_level_error_db < 1e-12);
        assert!((safe.peak_leakage - 1.0 / 64.0).abs() < 1e-12);
        assert!((safe.peak_shift - 1.0 / 128.0).abs() < 1e-12);
        assert!(safe.peak_step > 0.003 && safe.peak_step < 0.00521);
        let test = |from, to, channel| {
            RoutingReport::default().observe(2, &source, path(from, to), channel)
        };
        assert_eq!(
            test(0.0, 0.125, 0),
            Err(Error::RoutingLimitExceeded {
                object: 2,
                metric: "motion"
            })
        );
        assert_eq!(
            test(0.25, 0.25, 0),
            Err(Error::RoutingLimitExceeded {
                object: 2,
                metric: "direction"
            })
        );
        assert_eq!(
            test(0.125, 0.125, 2),
            Err(Error::RoutingLimitExceeded {
                object: 2,
                metric: "level"
            })
        );
        let bad = RoutingReport {
            peak_leakage: 0.020641,
            ..Default::default()
        };
        assert_eq!(
            bad.check::<11>(3),
            Err(Error::RoutingLimitExceeded {
                object: 3,
                metric: "leakage"
            })
        );
        let edge = RoutingReport {
            peak_level_error_db: 0.31,
            peak_step: 0.00523,
            ..Default::default()
        };
        assert!(edge.check::<5>(1).is_err());
        assert!(edge.check::<7>(1).is_err());
        assert!(edge.check::<9>(1).is_err());
        assert_eq!(edge.check::<11>(1), Ok(()));
    }
}
