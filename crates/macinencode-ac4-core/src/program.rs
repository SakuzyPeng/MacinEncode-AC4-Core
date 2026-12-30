//! 可重读的整片 A-JOC 选择。每个候选从独立初态开始，完整写至尾帧后才可进入评分。
//! 原始帧只在调用者提交最终方案时输出。见 ADR-0002、ADR-0021、ADR-0022。
mod analyze;
mod parameters;
use crate::{
    AjocConfig, AjocCoreLayout, AjocDownmix, AjocEncoder, AjocOptions, Error, ObjectMetadata,
    QualityEstimate, RoutingReport,
};
pub use analyze::LayoutEstimate;
pub use parameters::ParameterLocks;
use std::fmt;
use std::hash::{DefaultHasher, Hash, Hasher};

/// 每次调用从采样 0 开始，按对象顺序交付 48 kHz 单声道切片，LFE 始终在最后。
/// 数据允许不同的切块，采样值和长度须一致。`feed` 返回 false 时可提前结束本遍读取。
pub trait AjocPcmSource {
    type Error;

    /// # Errors
    /// 输入源可将打开和读取错误直接返回给调用方。
    fn replay(
        &mut self,
        feed: &mut dyn FnMut(&[&[f32]]) -> bool,
    ) -> std::result::Result<(), Self::Error>;
}

/// 整片选择始终只输出一个布局。两种模式都可独立决定是否自动调整未锁定的参数。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectionMode {
    /// 按整片预分析次序试编，选择首个通过预算及参照质量约束的布局。
    Balanced,
    /// 覆盖全部可用布局，保护参照中最差对象的信噪比，再最大化各有效对象的平均信噪比。
    HighestQuality,
}

/// 已经在内存中的平面 PCM 可直接作为可重读输入。
impl AjocPcmSource for &[&[f32]] {
    type Error = core::convert::Infallible;
    fn replay(
        &mut self,
        feed: &mut dyn FnMut(&[&[f32]]) -> bool,
    ) -> std::result::Result<(), Self::Error> {
        feed(self);
        Ok(())
    }
}

/// 完整编码并排空后的候选摘要。内置估计不替代实解验收。
#[derive(Debug, Clone, PartialEq)]
pub struct TrialSummary {
    pub quality: QualityEstimate,
    pub routing: Option<RoutingReport>,
    pub frames: u64,
    pub bytes: u64,
    pub entries: usize,
    pub bands: usize,
    pub md_compat: u8,
    // 只供同一进程检查重放，一致性验收另比较完整文件。此值不参与选路。
    replay_hash: u64,
}

impl TrialSummary {
    /// 核对选定配置从头重编的帧数与内容摘要。
    #[must_use]
    pub fn matches_frames(&self, frames: &[Vec<u8>]) -> bool {
        let mut hash = DefaultHasher::new();
        for frame in frames {
            frame.hash(&mut hash);
        }
        self.frames == frames.len() as u64 && self.replay_hash == hash.finish()
    }
}

/// 候选未通过的具体参数或预算约束。`frame` 为零基帧号，编码前筛除时为空。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TrialFailure {
    pub frame: Option<u64>,
    pub error: Error,
}

/// 试编顺序中一项完整的配置与结果，便于重放。
#[derive(Debug, Clone, PartialEq)]
pub struct AjocTrial {
    pub layout: AjocCoreLayout,
    pub config: AjocConfig,
    pub result: std::result::Result<TrialSummary, TrialFailure>,
}

/// 保留所有已尝试的候选及最终采用的索引。
#[derive(Debug, Clone, PartialEq)]
pub struct AjocSelection {
    trials: Vec<AjocTrial>,
    selected: usize,
    ranking: Vec<LayoutEstimate>,
    reference: Option<usize>,
}

impl AjocSelection {
    /// 均衡模式的整片预分析次序。手动选路时为空。
    #[must_use]
    pub fn ranking(&self) -> &[LayoutEstimate] {
        &self.ranking
    }

    /// 本次选择用来保护最差对象的参照在试编清单中的位置。参照不合格时为空。
    #[must_use]
    pub const fn reference_index(&self) -> Option<usize> {
        self.reference
    }

    #[must_use]
    pub fn trials(&self) -> &[AjocTrial] {
        &self.trials
    }

    /// 通过所有约束的已选候选在 [`Self::trials`] 中的零基序号。
    #[must_use]
    pub const fn selected_index(&self) -> usize {
        self.selected
    }

    /// 选定路数和所有编码参数。整片重编时按同一 `AjocOptions` 处理。
    #[must_use]
    pub fn selected(&self) -> &AjocTrial {
        self.trials.get(self.selected).expect("仅从成功候选构造")
    }

    #[must_use]
    pub fn summary(&self) -> &TrialSummary {
        self.selected().result.as_ref().expect("仅从成功候选构造")
    }
}

/// 读取错误与不适用某一候选的情况分开报告。
#[derive(Debug)]
pub enum SelectionError<E> {
    Input(E),
    Invalid(Error),
    Empty,
    InputTooLong,
    ChangedInput,
    RequiresDynamicCore,
    NoCandidate(Vec<AjocTrial>),
}

impl<E: fmt::Display> fmt::Display for SelectionError<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Input(e) => write!(f, "error reading object PCM: {e}"),
            Self::Invalid(e) => e.fmt(f),
            Self::Empty => f.write_str("cannot select an A-JOC configuration for empty input"),
            Self::InputTooLong => f.write_str("object PCM exceeds the supported sampling timeline"),
            Self::ChangedInput => f.write_str("object PCM changed between encoding passes"),
            Self::RequiresDynamicCore => {
                f.write_str("program selection requires a dynamic A-JOC core")
            }
            Self::NoCandidate(trials) => {
                write!(
                    f,
                    "no eligible A-JOC candidate ({} attempted)",
                    trials.len()
                )?;
                for trial in trials {
                    if let Err(failure) = trial.result {
                        write!(f, "\n  {} channels", trial.layout.channels())?;
                        if let Some(frame) = failure.frame {
                            write!(f, ", frame {frame}")?;
                        }
                        write!(f, ": {}", failure.error)?;
                    }
                }
                Ok(())
            }
        }
    }
}

impl<E: std::error::Error + 'static> std::error::Error for SelectionError<E> {}

/// 比较不同切块下的每路原始采样。只用于发现违规的源，不作为持久标识。
#[derive(Debug, PartialEq, Eq)]
struct Fingerprint {
    samples: u64,
    channels: Vec<u64>,
}

fn recoverable(error: Error) -> bool {
    matches!(
        error,
        Error::ConstantRateBudgetExceeded { .. }
            | Error::SubstreamPayloadTooLarge { .. }
            | Error::CapacityExceeded { .. }
            | Error::QuantizedLineOutOfRange { .. }
            | Error::UnsupportedMdCompat { .. }
            | Error::PlaybackUnavailable { .. }
            | Error::DrpObjectDuration { .. }
            | Error::DrpObjectStartup { .. }
            | Error::RoutingLimitExceeded { .. }
    )
}

fn visit<S: AjocPcmSource + ?Sized>(
    source: &mut S,
    objects: usize,
    lfe: bool,
    mut consume: impl FnMut(&[&[f32]]) -> crate::Result<()>,
) -> std::result::Result<Fingerprint, SelectionError<S::Error>> {
    let mut hashes = vec![DefaultHasher::new(); objects.saturating_add(usize::from(lfe))];
    let mut samples = 0_u64;
    let mut failed = None;
    source
        .replay(&mut |chunk| {
            if failed.is_some() {
                return false;
            }
            // 即使源一次提交整部节目，也只在试编时短暂保留几帧。
            let length = chunk.first().map_or(0, |s| s.len());
            if chunk.len() != hashes.len() || chunk.iter().any(|x| x.len() != length) {
                failed = Some(SelectionError::Invalid(if lfe {
                    Error::LfeInputMismatch {
                        objects,
                        slices: chunk.len(),
                    }
                } else {
                    Error::ObjectInputMismatch {
                        objects,
                        slices: chunk.len(),
                    }
                }));
                return false;
            }
            let Some(total) = samples
                .checked_add(length as u64)
                .filter(|&n| i64::try_from(n).is_ok())
            else {
                failed = Some(SelectionError::InputTooLong);
                return false;
            };
            samples = total;
            for begin in (0..length).step_by(8192) {
                let end = length.min(begin.saturating_add(8192));
                let slices: Vec<_> = chunk
                    .iter()
                    .map(|c| c.get(begin..end).expect("已核对各路长度"))
                    .collect();
                if let Err(e) = consume(&slices) {
                    failed = Some(SelectionError::Invalid(e));
                    return false;
                }
            }
            for (hash, pcm) in hashes.iter_mut().zip(chunk) {
                for sample in *pcm {
                    hash.write_u32(sample.to_bits());
                }
            }
            true
        })
        .map_err(SelectionError::Input)?;
    if let Some(e) = failed {
        return Err(e);
    }
    if samples == 0 {
        return Err(SelectionError::Empty);
    }
    Ok(Fingerprint {
        samples,
        channels: hashes.iter().map(Hasher::finish).collect(),
    })
}

fn trial<const N: usize, S: AjocPcmSource + ?Sized>(
    source: &mut S,
    objects: &[ObjectMetadata],
    config: AjocConfig,
    options: AjocOptions,
    identity: &mut Option<Fingerprint>,
    at: &mut Option<u64>,
) -> std::result::Result<TrialSummary, SelectionError<S::Error>> {
    let mut encoder = AjocEncoder::<N>::with_options(config, objects, options)
        .map_err(SelectionError::Invalid)?;
    if let Some(prior) = identity.as_ref() {
        encoder
            .check_program_length(prior.samples)
            .map_err(SelectionError::Invalid)?;
    }
    let mut output = DefaultHasher::new();
    let mut bytes = 0_u64;
    let mut note = |frames: Vec<Vec<u8>>| {
        for frame in frames {
            frame.hash(&mut output);
            bytes = bytes.saturating_add(frame.len() as u64);
        }
    };
    let check = visit(source, objects.len(), config.lfe, |pieces| {
        let frames = encoder
            .push(pieces)
            .inspect_err(|_| *at = Some(encoder.frames_written()))?;
        note(frames);
        Ok(())
    })?;
    if identity.as_ref().is_some_and(|prior| *prior != check) {
        return Err(SelectionError::ChangedInput);
    }
    *identity = Some(check);
    let mut tail = Vec::new();
    let before = encoder.frames_written();
    let (record, analysis) = encoder.finish_analyzed(&mut tail).map_err(|error| {
        if !matches!(
            error,
            Error::DrpObjectDuration { .. } | Error::DrpObjectStartup { .. }
        ) {
            *at = Some(before.saturating_add(tail.len() as u64));
        }
        SelectionError::Invalid(error)
    })?;
    note(tail);
    Ok(TrialSummary {
        quality: analysis.quality.expect("整片试编始终请求质量估计"),
        routing: analysis.routing,
        frames: record.frames,
        bytes,
        entries: record.iframes.len(),
        bands: record.bands.count(),
        md_compat: record.md_compat,
        replay_hash: output.finish(),
    })
}

struct Search<'a, S: AjocPcmSource + ?Sized> {
    source: &'a mut S,
    config: AjocConfig,
    objects: &'a [ObjectMetadata],
    options: AjocOptions,
    tuning: Option<ParameterLocks>,
    identity: Option<Fingerprint>,
    ranking: Vec<LayoutEstimate>,
    reference: Option<usize>,
    trials: Vec<AjocTrial>,
}

impl<'a, S: AjocPcmSource + ?Sized> Search<'a, S> {
    fn new(
        source: &'a mut S,
        objects: &'a [ObjectMetadata],
        config: AjocConfig,
        mut options: AjocOptions,
        tuning: Option<ParameterLocks>,
    ) -> std::result::Result<Self, SelectionError<S::Error>> {
        if config.downmix != AjocDownmix::Dynamic {
            return Err(SelectionError::RequiresDynamicCore);
        }
        options.estimate_quality = true;
        Ok(Self {
            source,
            config,
            objects,
            options,
            tuning,
            identity: None,
            ranking: Vec::new(),
            reference: None,
            trials: Vec::new(),
        })
    }

    fn attempt(
        &mut self,
        layout: AjocCoreLayout,
        config: AjocConfig,
    ) -> std::result::Result<usize, SelectionError<S::Error>> {
        if let Some(index) = self
            .trials
            .iter()
            .position(|t| t.layout == layout && t.config == config)
        {
            return Ok(index);
        }
        let mut at = None;
        macro_rules! encode {
            ($n:literal) => {
                trial::<$n, S>(
                    self.source,
                    self.objects,
                    config,
                    self.options,
                    &mut self.identity,
                    &mut at,
                )
            };
        }
        let attempt = match layout {
            AjocCoreLayout::Five => encode!(5),
            AjocCoreLayout::Seven => encode!(7),
            AjocCoreLayout::Nine => encode!(9),
            AjocCoreLayout::Eleven => encode!(11),
        };
        let result = match attempt {
            Ok(stats) => Ok(stats),
            Err(SelectionError::Invalid(error)) if recoverable(error) => {
                Err(TrialFailure { frame: at, error })
            }
            Err(other) => return Err(other),
        };
        let index = self.trials.len();
        self.trials.push(AjocTrial {
            layout,
            config,
            result,
        });
        Ok(index)
    }

    fn layout_trials(
        &mut self,
        layout: AjocCoreLayout,
    ) -> std::result::Result<Vec<usize>, SelectionError<S::Error>> {
        let mut indices = Vec::new();
        for config in parameters::candidates(self.config, layout, self.objects.len(), self.tuning) {
            let index = self.attempt(layout, config)?;
            indices.push(index);
            if matches!(
                self.trials.get(index).map(|t| &t.result),
                Some(Err(TrialFailure { frame: None, .. }))
            ) {
                break; // 调参不能改变给定路数的等级下限和播放时序。
            }
        }
        Ok(indices)
    }

    /// 在同一路数内，以试编首项即原始参数作为调参的参照。
    fn best_layout(
        &mut self,
        layout: AjocCoreLayout,
        floor: Option<usize>,
    ) -> std::result::Result<Option<usize>, SelectionError<S::Error>> {
        let indices = self.layout_trials(layout)?;
        let baseline = indices
            .first()
            .copied()
            .filter(|&i| self.quality(i).is_some());
        if self.ranking.is_empty() {
            self.reference = baseline;
        }
        let Some(reference) = floor.and_then(|i| self.quality(i)) else {
            return Ok(self.best(indices, baseline));
        };
        // 同一路数原参数若达不到五路参照，仍需检查该路数的其他参数。
        let eligible = |i: &usize| {
            self.quality(*i).is_some_and(|q| {
                q.minimum_snr_db >= reference.minimum_snr_db
                    && q.mean_snr_db >= reference.mean_snr_db
                    && baseline.and_then(|j| self.quality(j)).is_none_or(|base| {
                        q.minimum_snr_db >= base.minimum_snr_db && q.mean_snr_db >= base.mean_snr_db
                    })
            })
        };
        Ok(self.best(
            indices.into_iter().filter(eligible),
            baseline.filter(eligible),
        ))
    }

    fn analyze(&mut self) -> std::result::Result<(), SelectionError<S::Error>> {
        let mut available = Vec::new();
        for layout in analyze::LAYOUTS {
            match self
                .options
                .resolve_level(&self.config, layout, self.objects.len())
            {
                Ok(_) => available.push(layout),
                Err(error) if recoverable(error) => {
                    self.attempt(layout, self.config)?;
                }
                Err(error) => return Err(SelectionError::Invalid(error)),
            }
        }
        if !available.is_empty() {
            let (mut ranking, identity) =
                analyze::preference(self.source, self.objects, self.config)?;
            ranking.retain(|r| available.contains(&r.layout));
            self.ranking = ranking;
            self.identity = Some(identity);
        }
        Ok(())
    }

    fn balanced(&mut self) -> std::result::Result<Option<usize>, SelectionError<S::Error>> {
        let reference = if self
            .ranking
            .iter()
            .any(|r| r.layout == AjocCoreLayout::Five)
        {
            self.best_layout(AjocCoreLayout::Five, None)?
        } else {
            None
        };
        self.reference = reference;
        for rank in self.ranking.clone() {
            let result = if rank.layout == AjocCoreLayout::Five {
                reference
            } else {
                self.best_layout(rank.layout, reference)?
            };
            if result.is_some() {
                return Ok(result);
            }
        }
        Ok(None)
    }

    fn highest(
        &mut self,
        balanced: Option<usize>,
    ) -> std::result::Result<Option<usize>, SelectionError<S::Error>> {
        // 均衡模式已要求最低值和平均值都不低于可用的手动五路。沿用其完整候选作参照。
        self.reference = balanced.or(self.reference);
        for rank in self.ranking.clone() {
            self.layout_trials(rank.layout)?;
        }
        Ok(self.best(0..self.trials.len(), self.reference))
    }

    fn priority(&self, index: usize) -> (usize, usize) {
        let t = self.trials.get(index).expect("有效候选");
        let rank = parameters::candidates(self.config, t.layout, self.objects.len(), self.tuning)
            .iter()
            .position(|&c| c == t.config)
            .expect("候选来自参数表");
        (t.layout.channels(), rank)
    }

    fn quality(&self, index: usize) -> Option<&QualityEstimate> {
        Some(&self.trials.get(index)?.result.as_ref().ok()?.quality)
    }

    fn best(
        &self,
        indices: impl IntoIterator<Item = usize>,
        baseline: Option<usize>,
    ) -> Option<usize> {
        let reference = baseline.and_then(|k| self.quality(k));
        let mut best = baseline;
        for index in indices {
            let Some(q) = self.quality(index) else {
                continue;
            };
            if let Some(floor) = reference
                && q.minimum_snr_db < floor.minimum_snr_db
            {
                continue;
            }
            // 只按未舍入值比较，完全持平优先原始参照，然后按稳定配置次序。
            if best.is_none_or(|k| {
                let current = self.quality(k).expect("有效候选");
                q.mean_snr_db > current.mean_snr_db
                    || (q.mean_snr_db == current.mean_snr_db
                        && Some(k) != baseline
                        && self.priority(index) < self.priority(k))
            }) {
                best = Some(index);
            }
        }
        best
    }

    fn finish(
        self,
        selected: Option<usize>,
    ) -> std::result::Result<AjocSelection, SelectionError<S::Error>> {
        if let Some(selected) = selected {
            Ok(AjocSelection {
                trials: self.trials,
                selected,
                ranking: self.ranking,
                reference: self.reference,
            })
        } else {
            Err(SelectionError::NoCandidate(self.trials))
        }
    }
}

/// 在指定的动态核心路数内试编未锁定的参数，返回可从头重放的配置及所有候选结果。
/// 使用同一份 PCM、对象元数据和 `options`，按 [`AjocSelection::selected`] 的布局和配置重新编码，
/// 可用 [`TrialSummary::matches_frames`] 在写入文件之前复核结果。
///
/// # Errors
///
/// 输入损坏、参数组合非法或各遍的输入不同则立即停止。候选超出帧预算时继续尝试其他允许的写法。
/// 所有候选都被拒绝时返回 [`SelectionError::NoCandidate`]，包括各自的失败帧及原因。
pub fn tune_ajoc<S: AjocPcmSource + ?Sized>(
    source: &mut S,
    objects: &[ObjectMetadata],
    layout: AjocCoreLayout,
    config: AjocConfig,
    options: AjocOptions,
    locks: ParameterLocks,
) -> std::result::Result<AjocSelection, SelectionError<S::Error>> {
    let mut search = Search::new(source, objects, config, options, Some(locks))?;
    let selected = search.best_layout(layout, None)?;
    search.finish(selected)
}

/// 按整片元数据及分块 PCM 选择一个动态核心布局。返回的所有路数均为全带路数，LFE 独立传输。
/// 每个候选都从采样 0 编码到尾帧，输入只需支持顺序重读。传入 `None` 保持全部原始参数。
/// 可以按 [`AjocSelection::selected`] 重放最终方案，输出前用 [`TrialSummary::matches_frames`] 核对。
///
/// # Errors
///
/// 读取失败、非法输入和多遍内容不一致会立即终止。所有路数均无法满足约束时返回
/// [`SelectionError::NoCandidate`]，列明各配置未能完成编码的原因。
pub fn select_ajoc<S: AjocPcmSource + ?Sized>(
    source: &mut S,
    objects: &[ObjectMetadata],
    mode: SelectionMode,
    config: AjocConfig,
    options: AjocOptions,
    tuning: Option<ParameterLocks>,
) -> std::result::Result<AjocSelection, SelectionError<S::Error>> {
    let mut search = Search::new(source, objects, config, options, tuning)?;
    search.analyze()?;
    let balanced = search.balanced()?;
    let selected = match mode {
        SelectionMode::Balanced => balanced,
        SelectionMode::HighestQuality => search.highest(balanced)?,
    };
    search.finish(selected)
}

#[cfg(test)]
mod tests;
