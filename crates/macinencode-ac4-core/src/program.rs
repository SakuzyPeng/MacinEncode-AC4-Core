//! 可重读的整片 A-JOC 选择。每个候选从独立初态开始，完整写至尾帧后才可进入评分。
//! 原始帧只在调用者提交最终方案时输出。见 ADR-0002、ADR-0021、ADR-0022。
mod parameters;
use crate::{
    AjocCoreLayout, AjocDownmix, AjocEncoder, AjocOptions, Error, M3Config, ObjectMetadata,
    QualityEstimate, RoutingReport,
};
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
    pub config: M3Config,
    pub result: std::result::Result<TrialSummary, TrialFailure>,
}

/// 保留所有已尝试的候选及最终采用的索引。
#[derive(Debug, Clone, PartialEq)]
pub struct AjocSelection {
    trials: Vec<AjocTrial>,
    selected: usize,
}

impl AjocSelection {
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
    )
}

fn trial<const N: usize, S: AjocPcmSource + ?Sized>(
    source: &mut S,
    objects: &[ObjectMetadata],
    config: M3Config,
    options: AjocOptions,
    identity: &mut Option<Fingerprint>,
    at: &mut Option<u64>,
) -> std::result::Result<TrialSummary, SelectionError<S::Error>> {
    let mut encoder = AjocEncoder::<N>::with_options(config, objects, options)
        .map_err(SelectionError::Invalid)?;
    let mut hashes =
        vec![DefaultHasher::new(); objects.len().saturating_add(usize::from(config.lfe))];
    let mut output = DefaultHasher::new();
    let mut bytes = 0_u64;
    let mut note = |frames: Vec<Vec<u8>>| {
        for frame in frames {
            frame.hash(&mut output);
            bytes = bytes.saturating_add(frame.len() as u64);
        }
    };
    let mut failed = None;
    source
        .replay(&mut |chunk| {
            if failed.is_some() {
                return false;
            }
            // 即使源一次提交整部节目，也只在试编时短暂保留几帧。
            let length = chunk.first().map_or(0, |s| s.len());
            if chunk.len() != hashes.len() || chunk.iter().any(|x| x.len() != length) {
                failed = Some(if config.lfe {
                    Error::LfeInputMismatch {
                        objects: objects.len(),
                        slices: chunk.len(),
                    }
                } else {
                    Error::ObjectInputMismatch {
                        objects: objects.len(),
                        slices: chunk.len(),
                    }
                });
                return false;
            }
            for begin in (0..length).step_by(8192) {
                let end = length.min(begin.saturating_add(8192));
                let slices: Vec<_> = chunk
                    .iter()
                    .map(|c| c.get(begin..end).expect("已核对各路长度"))
                    .collect();
                match encoder.push(&slices) {
                    Ok(frames) => note(frames),
                    Err(error) => {
                        *at = Some(encoder.frames_written());
                        failed = Some(error);
                        return false;
                    }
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
        return Err(SelectionError::Invalid(e));
    }
    let mut tail = Vec::new();
    let before = encoder.frames_written();
    let (record, analysis) = encoder.finish_analyzed(&mut tail).map_err(|error| {
        *at = Some(before.saturating_add(tail.len() as u64));
        SelectionError::Invalid(error)
    })?;
    note(tail);
    if record.input_samples == 0 {
        return Err(SelectionError::Empty);
    }
    let check = Fingerprint {
        samples: record.input_samples,
        channels: hashes.iter().map(Hasher::finish).collect(),
    };
    if identity.as_ref().is_some_and(|prior| *prior != check) {
        return Err(SelectionError::ChangedInput);
    }
    *identity = Some(check);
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
    config: M3Config,
    objects: &'a [ObjectMetadata],
    options: AjocOptions,
    tuning: Option<ParameterLocks>,
    identity: Option<Fingerprint>,
    trials: Vec<AjocTrial>,
}

impl<'a, S: AjocPcmSource + ?Sized> Search<'a, S> {
    fn new(
        source: &'a mut S,
        objects: &'a [ObjectMetadata],
        config: M3Config,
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
            trials: Vec::new(),
        })
    }

    fn attempt(
        &mut self,
        layout: AjocCoreLayout,
        config: M3Config,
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

    /// 手动布局下以给定参数为参照。若原配置被拒绝，不能把拒绝当作低分。
    fn best_layout(
        &mut self,
        layout: AjocCoreLayout,
    ) -> std::result::Result<Option<usize>, SelectionError<S::Error>> {
        let mut indices = Vec::new();
        for config in parameters::candidates(self.config, layout, self.objects.len(), self.tuning) {
            let index = self.attempt(layout, config)?;
            indices.push(index);
            if matches!(
                self.trials.get(index).map(|t| &t.result),
                Some(Err(TrialFailure { frame: None, .. }))
            ) {
                break; // 参数选择不能降低给定路数的最低兼容等级。
            }
        }
        let baseline = indices
            .first()
            .copied()
            .filter(|&k| self.quality(k).is_some());
        Ok(self.best(indices, baseline))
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
                    || (q.mean_snr_db == current.mean_snr_db && Some(k) != baseline && index < k)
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
    config: M3Config,
    options: AjocOptions,
    locks: ParameterLocks,
) -> std::result::Result<AjocSelection, SelectionError<S::Error>> {
    let mut search = Search::new(source, objects, config, options, Some(locks))?;
    let selected = search.best_layout(layout)?;
    search.finish(selected)
}

#[cfg(test)]
mod tests;
