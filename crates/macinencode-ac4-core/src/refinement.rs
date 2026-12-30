//! 单声道实验性局部细化。以块自适应量化为起点，用两个带宽模型回放，仅在当前输出跳步的频带误差超限时试选比例因子。
//! 搜索次序、门限和轮数都是工程选择，见 ADR-0003。

mod model;

use crate::asf::{block_scale_factor, encode, quantize_lines, reconstruct_lines};
use crate::encoder::MonoConfig;
use crate::error::{Error, Result};
use crate::frame::{SequenceCounter, write_raw_frame};
use crate::mdct::{LONG_BLOCK_LINES as N, LongFrameMdct};
use model::{Bandwidth, Model, PATHS, Reference};
use std::collections::VecDeque;

// 修改块 k 或 k+1 会影响输出跳步 k−2…k+2。计算这些输出用到变换块 k−3…k+4。
const HISTORY: usize = 3;
const LOOKAHEAD: usize = 4;
const MAX_ROUNDS: usize = 4;
const MAX_STEPS: u8 = 12;

#[derive(Debug)]
struct Variant {
    scale: u8,
    frame: Vec<u8>,
    output: [Vec<f64>; 2],
}

impl Variant {
    fn new(
        lines: &[f64; N],
        scale: u8,
        counter: SequenceCounter,
        limit: usize,
        mdct: &LongFrameMdct,
        model: &Model,
    ) -> Result<Self> {
        let q = quantize_lines(lines, scale)?;
        let frame = write_raw_frame(counter, &encode(&q, scale)?, limit)?;
        let pcm = if q.iter().any(|&v| v != 0) {
            mdct.inverse_windowed(&reconstruct_lines(&q, scale))
        } else {
            Vec::new()
        };
        Ok(Self {
            scale,
            frame,
            output: PATHS.map(|path| model.filter(&pcm, path)),
        })
    }
}

#[derive(Debug)]
struct Block {
    lines: Box<[f64; N]>,
    counter: SequenceCounter,
    choice: Variant,
    // 输入采样用 ASF 幅度单位。空切片表示这个跳步没有参考能量（含排空块）。
    source: Vec<f64>,
    direct_limited: Vec<f64>,
}

#[derive(Debug)]
pub(crate) struct LocalRefiner {
    model: Model,
    blocks: VecDeque<Block>,
    next: usize,
    config: MonoConfig,
}

impl LocalRefiner {
    pub(crate) fn new(config: MonoConfig) -> Self {
        Self {
            model: Model::new(),
            blocks: VecDeque::with_capacity(HISTORY + LOOKAHEAD + 1),
            next: 0,
            config,
        }
    }

    pub(crate) fn pending(&self) -> usize {
        self.blocks.len().saturating_sub(self.next)
    }

    pub(crate) fn push(
        &mut self,
        mdct: &LongFrameMdct,
        lines: [f64; N],
        input: &[f64; N],
        valid: usize,
        counter: SequenceCounter,
    ) -> Result<Option<Vec<u8>>> {
        let scale = block_scale_factor(&lines, self.config.scale_factor);
        let choice = Variant::new(
            &lines,
            scale,
            counter,
            self.config.frame_limit_bytes,
            mdct,
            &self.model,
        )?;
        let pcm = input.get(..valid).expect("输入有效长度至多一个跳步");
        let source = if pcm.iter().any(|&x| x != 0.0) {
            pcm.to_vec()
        } else {
            Vec::new()
        };
        let direct_limited = self.model.filter(input, Bandwidth::Limited);
        self.blocks.push_back(Block {
            lines: Box::new(lines),
            counter,
            choice,
            source,
            direct_limited,
        });
        if self.pending() > LOOKAHEAD {
            self.emit(mdct).map(Some)
        } else {
            Ok(None)
        }
    }

    /// 输入结束后，队列之外的历史与未来都为零。每次只交付一个已经确定的原始帧。
    pub(crate) fn emit(&mut self, mdct: &LongFrameMdct) -> Result<Vec<u8>> {
        self.refine(mdct)?;
        let block = self.blocks.get_mut(self.next).expect("有待写出的块");
        let frame = core::mem::take(&mut block.choice.frame);
        self.next = self.next.saturating_add(1);
        if self.next > HISTORY {
            self.blocks.pop_front();
            self.next = HISTORY;
        }
        Ok(frame)
    }

    fn reference(&self, hop: usize) -> Option<Reference> {
        let pcm = &self.blocks.get(hop)?.source;
        if pcm.is_empty() {
            return None;
        }
        let mut limited = vec![0.0; pcm.len()];
        // 每个输入跳步的直通滤波输出覆盖前、本、后三个跳步。
        let last = hop.saturating_add(1);
        for i in hop.saturating_sub(1)..=last {
            if let Some(block) = self.blocks.get(i) {
                add_hop(&mut limited, &block.direct_limited, last.saturating_sub(i));
            }
        }
        Some(self.model.reference(pcm, &limited))
    }

    fn excess(
        &self,
        hop: usize,
        reference: &Reference,
        change: Option<(usize, &Variant)>,
    ) -> [u32; 2] {
        PATHS.map(|path| {
            let mut sum = vec![0.0; reference.len];
            let last = hop.saturating_add(2);
            for i in hop.saturating_sub(1)..=last {
                if let Some(block) = self.blocks.get(i) {
                    let choice = change
                        .filter(|(id, _)| *id == i)
                        .map_or(&block.choice, |(_, v)| v);
                    let contribution = match path {
                        Bandwidth::Full => &choice.output[0],
                        Bandwidth::Limited => &choice.output[1],
                    };
                    add_hop(&mut sum, contribution, last.saturating_sub(i));
                }
            }
            self.model.excess(reference, &sum, path)
        })
    }

    fn refine(&mut self, mdct: &LongFrameMdct) -> Result<()> {
        let target = self.next;
        let Some(reference) = self.reference(target) else {
            return Ok(());
        };
        if self.excess(target, &reference, None) == [0; 2] {
            return Ok(());
        }
        let mut gates = vec![(target, reference)];
        for hop in target.saturating_sub(2)..=target.saturating_add(2) {
            if hop != target
                && let Some(r) = self.reference(hop)
            {
                gates.push((hop, r));
            }
        }
        for _ in 0..MAX_ROUNDS {
            let before: Vec<_> = gates
                .iter()
                .map(|(i, r)| self.excess(*i, r, None))
                .collect();
            if before.first() == Some(&[0; 2]) {
                break;
            }
            let Some((i, trial)) = self.best_trial(mdct, &gates, &before)? else {
                break;
            };
            self.blocks.get_mut(i).expect("试选块仍在窗口内").choice = trial;
        }
        Ok(())
    }

    fn best_trial(
        &self,
        mdct: &LongFrameMdct,
        gates: &[(usize, Reference)],
        before: &[[u32; 2]],
    ) -> Result<Option<(usize, Variant)>> {
        let mut best = None;
        let mut best_rank = (grade(before), 0_u8);
        for steps in 1..=MAX_STEPS {
            let mut resolved = false;
            for i in self.next..=self.next.saturating_add(1) {
                let Some(block) = self.blocks.get(i) else {
                    continue;
                };
                let Some(scale) = block.choice.scale.checked_sub(steps) else {
                    continue;
                };
                let trial = match Variant::new(
                    &block.lines,
                    scale,
                    block.counter,
                    self.config.frame_limit_bytes,
                    mdct,
                    &self.model,
                ) {
                    Ok(v) => v,
                    // 无法表示或装入该帧的试选因子没有资格替代已可写的基线。
                    Err(Error::QuantizedLineOutOfRange { .. } | Error::CapacityExceeded { .. }) => {
                        continue;
                    }
                    Err(e) => return Err(e),
                };
                if let Some((score, clears_target)) = self.score_trial(gates, before, i, &trial)
                    && (score, steps) < best_rank
                {
                    best_rank = (score, steps);
                    best = Some((i, trial));
                    resolved = clears_target;
                }
            }
            if resolved {
                break;
            }
        }
        Ok(best)
    }

    fn score_trial(
        &self,
        gates: &[(usize, Reference)],
        before: &[[u32; 2]],
        block: usize,
        trial: &Variant,
    ) -> Option<((usize, u32), bool)> {
        let mut count = 0_usize;
        let mut excess = 0_u32;
        let mut clears_target = false;
        for ((hop, r), old) in gates.iter().zip(before) {
            let new = self.excess(*hop, r, Some((block, trial)));
            let (n, db) = grade(&[new]);
            if *hop == self.next {
                if (n, db) >= grade(core::slice::from_ref(old)) {
                    return None;
                }
                clears_target = n == 0;
            }
            // 保护已通过的跳步/带宽项，同时保护先前已处理跳步的剩余误差。
            if old
                .iter()
                .zip(new)
                .any(|(&a, b)| (a == 0 || *hop < self.next) && b > a)
            {
                return None;
            }
            count = count.saturating_add(n);
            excess = excess.saturating_add(db);
        }
        Some(((count, excess), clears_target))
    }
}

fn add_hop(sum: &mut [f64], signal: &[f64], hop: usize) {
    if let Some(part) = signal.as_chunks::<N>().0.get(hop) {
        for (y, v) in sum.iter_mut().zip(part) {
            *y += v;
        }
    }
}

/// 先最小化超限的“跳步/带宽”项数，再最小化超限量之和。
fn grade(excess: &[[u32; 2]]) -> (usize, u32) {
    let values = excess.iter().flatten().copied().filter(|v| *v > 0);
    (values.clone().count(), values.sum())
}
