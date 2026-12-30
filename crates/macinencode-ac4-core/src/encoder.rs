//! 单声道编码器：把一路 48 kHz PCM 编成 `raw_ac4_frame`（ADR-0003）。
//!
//! PCM 按任意长度的片段流式送入（ADR-0002 第 6 条），输出与切分方式无关。第 i 帧的长块覆盖输入采样
//! `[(i − 1) × 2048, (i + 1) × 2048)`，首块之前和输入末尾之后补零。每帧依次经 [`LongFrameMdct`] 变换、
//! 用块内统一的比例因子量化并编码（[`LongFrameSpectrum::quantize`]），再写成 `raw_ac4_frame`。
//! [`MonoEncoder::new`] 固定比例因子，[`MonoEncoder::new_block_adaptive`] 按块的谱峰值选取，
//! [`MonoEncoder::new_locally_refined`] 用重建误差试调相邻长块。
//!
//! 在 ADR-0003 的参考输出设置下，输入采样 `t` 对应未裁剪输出的采样 `t + 3392`。
//! 下表按采样路径分解这一延迟。
//!
//! | 环节 | 采样数 | 依据 |
//! | --- | --- | --- |
//! | MDCT 重叠，首块覆盖 `[−2048, 2048)` | 2048 | `mdct` 模块的重建测试 |
//! | 帧对齐，23.4375 fps | 352 | `TS103190-1:v1.4.1:5.6.2` 表 188 |
//! | QMF 分析与合成 | 577 | Pseudocode 65、66 与表 D.3 的 QWIN，见本模块测试 |
//! | 送入 QMF 合成前保留的 6 个时隙 | 384 | `TS103190-1:v1.4.1:5.7.1` |
//! | 参考播放器输出的附加延迟 | 31 | ADR-0003 的脉冲实测 |
//!
//! 单声道 SIMPLE 同样经过 QMF 分析与合成（`TS103190-2:v1.3.1:4.8.3.9`、`TS103190-2:v1.3.1:4.8.7`）。
//! 输入结束时补零并排空重叠，写足覆盖解码输出 `[D, D + N)` 的帧，`N` 为输入采样数。

use crate::asf::block_scale_factor;
use crate::bits::BitWriter;
use crate::error::{Error, Result};
use crate::frame::{LongFrameSpectrum, SequenceCounter, write_raw_frame};
use crate::mdct::{LONG_BLOCK_LINES, LONG_BLOCK_WINDOW, LongFrameMdct};
use crate::refinement::LocalRefiner;

/// 输入采样 `t` 在 ADR-0003 的参考解码器未裁剪输出中的位置是 `t + MONO_DELAY`。
pub const MONO_DELAY: u64 = 3392;

/// 首个分析窗相对输入采样 0 的起点：首块覆盖 `[−2048, 2048)`。
pub const MONO_FIRST_WINDOW_START: i64 = -2048;

/// 每帧的输入采样数，即帧之间的跳步。
const HOP: u64 = 2048;

/// 归一化 PCM 的 1.0 满幅对应 32768 个 ASF 时域幅度单位，见 ADR-0003 的电平实测。
const ASF_UNITS_PER_FULL_SCALE: f64 = 32_768.0;

/// 单声道的编码设置。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MonoConfig {
    /// 固定模式的比例因子，也是块自适应与局部细化模式允许的最大比例因子。
    /// 各块的谱增益为 `2^((sf − 100) / 4)` 个 ASF 幅度单位。
    pub scale_factor: u8,
    /// 单个 `raw_ac4_frame` 的字节上限（ADR-0003 第 7 条）。
    pub frame_limit_bytes: usize,
}

/// 编码结果的时间记录（ADR-0002 第 1 条、ADR-0003 第 9 条）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MonoRecord {
    /// 首个分析窗相对输入采样 0 的起点。
    pub first_window_start: i64,
    /// 总延迟 `D`。
    pub delay: u64,
    /// 输入采样数 `N`。
    pub input_samples: u64,
    /// 写出的帧数。
    pub frames: u64,
}

/// 单声道编码器。用 [`MonoEncoder::push`] 送入 PCM，最后调用 [`MonoEncoder::finish`]。
///
/// 任一调用返回错误后，编码器的状态不再对应已送入的输入，应当丢弃；此前返回的帧仍然有效。
#[derive(Debug)]
pub struct MonoEncoder {
    config: MonoConfig,
    mode: Quantization,
    mdct: LongFrameMdct,
    /// 当前长块的前半，即上一帧的输入。
    previous: Box<[f64; LONG_BLOCK_LINES]>,
    /// 当前帧的输入，前 `filled` 个有效。
    current: Box<[f64; LONG_BLOCK_LINES]>,
    filled: usize,
    counter: SequenceCounter,
    input_samples: u64,
    frames: u64,
}

#[derive(Debug)]
enum Quantization {
    Fixed,
    BlockAdaptive,
    LocallyRefined(Box<LocalRefiner>),
}

impl MonoEncoder {
    /// 按 `config` 构造编码器。
    ///
    /// # Errors
    ///
    /// `frame_limit_bytes` 换算成位数时溢出：[`Error::CapacityTooLarge`]。
    pub fn new(config: MonoConfig) -> Result<Self> {
        BitWriter::new(config.frame_limit_bytes)?;
        Ok(Self {
            config,
            mode: Quantization::Fixed,
            mdct: LongFrameMdct::new(),
            previous: Box::new([0.0; LONG_BLOCK_LINES]),
            current: Box::new([0.0; LONG_BLOCK_LINES]),
            filled: 0,
            counter: SequenceCounter::FIRST,
            input_samples: 0,
            frames: 0,
        })
    }

    /// 实验性块自适应量化。每个非零长块在 `min(100, scale_factor)..=scale_factor` 中
    /// 选取使量化峰值不超过 128 的最小比例因子。若无解则使用配置上限，量化值仍须在
    /// ASF 允许的 8191 以内。全零长块沿用配置的比例因子。
    ///
    /// # Errors
    ///
    /// 帧长上限的校验与 [`Self::new`] 相同。
    pub fn new_block_adaptive(config: MonoConfig) -> Result<Self> {
        Ok(Self {
            mode: Quantization::BlockAdaptive,
            ..Self::new(config)?
        })
    }

    /// 实验性局部细化。从块自适应因子开始，按 ADR-0003 的两种带宽模型回放，
    /// 在量化值和帧长均可表示的范围内试调。最多暂存四个待输出长块，`finish` 排空。
    /// 前视只影响交付原始帧的时间，码流的采样时间线和编辑窗口与其他模式相同。
    ///
    /// # Errors
    ///
    /// 帧长上限的校验与 [`Self::new`] 相同。
    pub fn new_locally_refined(config: MonoConfig) -> Result<Self> {
        let mut encoder = Self::new(config)?;
        encoder.mode = Quantization::LocallyRefined(Box::new(LocalRefiner::new(config)));
        Ok(encoder)
    }

    /// 已写出的原始帧数。局部细化的前视块在实际交付时计数。
    #[must_use]
    pub const fn frames_written(&self) -> u64 {
        self.frames
    }

    /// 送入一段归一化 PCM（1.0 为数字满幅），返回这段输入完成的帧，可能为空。
    ///
    /// # Errors
    ///
    /// - 采样不是有限值：[`Error::NonFiniteSample`]。
    /// - 量化或写帧出错：见 [`LongFrameSpectrum::quantize`] 与 [`write_raw_frame`]。
    pub fn push(&mut self, samples: &[f32]) -> Result<Vec<Vec<u8>>> {
        let mut frames = Vec::new();
        let mut rest = samples;
        while !rest.is_empty() {
            let room = LONG_BLOCK_LINES.saturating_sub(self.filled);
            let (head, tail) = rest.split_at(room.min(rest.len()));
            for (slot, sample) in self.current.iter_mut().skip(self.filled).zip(head) {
                if !sample.is_finite() {
                    return Err(Error::NonFiniteSample {
                        sample: self.input_samples,
                    });
                }
                *slot = f64::from(*sample) * ASF_UNITS_PER_FULL_SCALE;
                self.filled = self.filled.saturating_add(1);
                self.input_samples = self.input_samples.saturating_add(1);
            }
            rest = tail;
            if self.filled == LONG_BLOCK_LINES {
                frames.extend(self.encode_frame(LONG_BLOCK_LINES)?);
            }
        }
        Ok(frames)
    }

    /// 结束输入：补零并排空重叠，写足覆盖解码输出 `[D, D + N)` 的帧。没有输入时不写帧。
    ///
    /// # Errors
    ///
    /// 量化或写帧出错：见 [`LongFrameSpectrum::quantize`] 与 [`write_raw_frame`]。
    pub fn finish(self) -> Result<(Vec<Vec<u8>>, MonoRecord)> {
        let mut frames = Vec::new();
        let record = self.finish_into(&mut frames)?;
        Ok((frames, record))
    }

    /// 将尾帧追加到 `frames`，成功时返回整次编码的时间记录。若写尾帧失败，已成功追加的帧保留。
    /// 固定和块自适应量化时，调用方收集了全部前序帧，此时的长度就是写帧失败的帧号。
    /// 局部细化会先试编后续长块，失败的帧不一定紧接已写出的帧。
    ///
    /// # Errors
    ///
    /// 同 [`Self::finish`]。
    pub fn finish_into(mut self, frames: &mut Vec<Vec<u8>>) -> Result<MonoRecord> {
        let needed = if self.input_samples == 0 {
            0
        } else {
            MONO_DELAY.saturating_add(self.input_samples).div_ceil(HOP)
        };
        let pending = match &self.mode {
            Quantization::LocallyRefined(refiner) => refiner.pending() as u64,
            _ => 0,
        };
        for _ in self.frames.saturating_add(pending)..needed {
            let valid = self.filled;
            for slot in self.current.iter_mut().skip(self.filled) {
                *slot = 0.0;
            }
            frames.extend(self.encode_frame(valid)?);
        }
        if let Quantization::LocallyRefined(refiner) = &mut self.mode {
            while refiner.pending() > 0 {
                frames.push(refiner.emit(&self.mdct)?);
                self.frames = self.frames.saturating_add(1);
            }
        }
        Ok(MonoRecord {
            first_window_start: MONO_FIRST_WINDOW_START,
            delay: MONO_DELAY,
            input_samples: self.input_samples,
            frames: self.frames,
        })
    }

    /// 用上一帧和当前帧的输入组成长块，编码成一帧。
    fn encode_frame(&mut self, valid: usize) -> Result<Option<Vec<u8>>> {
        let mut block = [0.0; LONG_BLOCK_WINDOW];
        let (first, second) = block.split_at_mut(LONG_BLOCK_LINES);
        first.copy_from_slice(self.previous.as_slice());
        second.copy_from_slice(self.current.as_slice());
        let lines = self.mdct.forward(&block);
        let frame = match &mut self.mode {
            Quantization::LocallyRefined(refiner) => {
                refiner.push(&self.mdct, lines, &self.current, valid, self.counter)?
            }
            mode => {
                let sf = if matches!(mode, Quantization::BlockAdaptive) {
                    block_scale_factor(&lines, self.config.scale_factor)
                } else {
                    self.config.scale_factor
                };
                let spectrum = LongFrameSpectrum::quantize(&lines, sf)?;
                Some(write_raw_frame(
                    self.counter,
                    &spectrum,
                    self.config.frame_limit_bytes,
                )?)
            }
        };
        core::mem::swap(&mut self.previous, &mut self.current);
        self.filled = 0;
        self.counter = self.counter.next();
        self.frames = self.frames.saturating_add(u64::from(frame.is_some()));
        Ok(frame)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::asf::tests::{band_range, parse_frame};
    use crate::mdct::tests::ReferenceDecoder;
    use crate::tables::QWIN;
    use crate::{EditWindow, write_mp4, write_sync_frame};
    use core::f64::consts::PI;
    use sha2::{Digest, Sha256};

    const CONFIG: MonoConfig = MonoConfig {
        scale_factor: 160,
        frame_limit_bytes: 16_384,
    };

    fn add(left: usize, right: usize) -> usize {
        left.checked_add(right).expect("不溢出")
    }

    fn mul(left: usize, right: usize) -> usize {
        left.checked_mul(right).expect("不溢出")
    }

    /// 确定性的测试 PCM：衰减的正弦加伪随机噪声，幅度不超过 0.9。
    fn pcm(count: usize) -> Vec<f32> {
        let mut state = 7_u64;
        (0..count)
            .map(|index| {
                state = state
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407);
                let high = u32::try_from(state.wrapping_shr(40)).expect("高 24 位");
                let noise = f64::from(high) / 16_777_216.0 - 0.5;
                let time = f64::from(u32::try_from(index).expect("不溢出")) / 48_000.0;
                let tone = libm::sin(2.0 * PI * 997.0 * time);
                (0.6 * tone + 0.3 * noise) as f32
            })
            .collect()
    }

    fn encode(samples: &[f32], chunk: usize) -> (Vec<Vec<u8>>, MonoRecord) {
        encode_with(MonoEncoder::new(CONFIG).expect("配置合法"), samples, chunk)
    }

    fn encode_with(
        mut encoder: MonoEncoder,
        samples: &[f32],
        chunk: usize,
    ) -> (Vec<Vec<u8>>, MonoRecord) {
        let mut frames = Vec::new();
        for piece in samples.chunks(chunk) {
            frames.extend(encoder.push(piece).expect("应能编码"));
        }
        let (tail, record) = encoder.finish().expect("应能编码");
        frames.extend(tail);
        (frames, record)
    }

    #[test]
    fn frames_cover_the_delayed_input() {
        for (input_samples, frames) in [(0, 0), (1, 2), (704, 2), (705, 3), (4096, 4), (10_000, 7)]
        {
            let (encoded, record) = encode(&pcm(input_samples), 1000);
            assert_eq!(encoded.len(), frames, "{input_samples} 个输入采样");
            let expected = MonoRecord {
                first_window_start: -2048,
                delay: 3392,
                input_samples: u64::try_from(input_samples).expect("不溢出"),
                frames: u64::try_from(frames).expect("不溢出"),
            };
            assert_eq!(record, expected);
            // 解码输出 [0, frames × 2048) 覆盖 [D, D + N)。
            let covered = mul(frames, 2048);
            assert!(input_samples == 0 || add(3392, input_samples) <= covered);
        }
    }

    /// 每帧与按定义组块后单独编码的结果逐字节相同：第 i 帧的长块覆盖输入 `[(i − 1) × 2048, (i + 1) × 2048)`。
    #[test]
    fn frames_follow_the_block_layout() {
        let input = pcm(5000);
        let (encoded, record) = encode(&input, 4096);
        let frames = usize::try_from(record.frames).expect("不溢出");
        let padded: Vec<f64> = core::iter::repeat_n(0.0, 2048)
            .chain(input.iter().map(|&sample| f64::from(sample) * 32_768.0))
            .chain(core::iter::repeat_n(0.0, mul(frames, 2048)))
            .collect();
        let mdct = LongFrameMdct::new();
        let mut counter = SequenceCounter::FIRST;
        for (index, frame) in encoded.iter().enumerate() {
            let start = mul(index, 2048);
            let block: [f64; LONG_BLOCK_WINDOW] = padded
                .get(start..add(start, LONG_BLOCK_WINDOW))
                .expect("块范围")
                .try_into()
                .expect("一块 4096 个采样");
            let spectrum = LongFrameSpectrum::quantize(&mdct.forward(&block), CONFIG.scale_factor)
                .expect("应能编码");
            let expected =
                write_raw_frame(counter, &spectrum, CONFIG.frame_limit_bytes).expect("帧应放得下");
            assert_eq!(*frame, expected, "第 {index} 帧");
            counter = counter.next();
        }
    }

    /// 整段送入与任意切分送入的结果逐位相同（ADR-0002 第 6 条）。
    #[test]
    fn output_does_not_depend_on_chunking() {
        let input = pcm(9000);
        let whole = encode(&input, input.len());
        for chunk in [1, 7, 2047, 2048, 2049, 5000] {
            assert_eq!(encode(&input, chunk), whole, "片段长度 {chunk}");
        }
    }

    #[test]
    fn block_adaptation_uses_the_overlapping_block_including_the_tail() {
        let quiet = 1.0 / 4096.0;
        let mut input = vec![0.0; 7169];
        *input.get_mut(2047).expect("前块末采样") = 0.75;
        *input.last_mut().expect("末块采样") = quiet;
        let adaptive = || MonoEncoder::new_block_adaptive(CONFIG).expect("配置合法");
        let (frames, record) = encode_with(adaptive(), &input, input.len());
        let (split, split_record) = encode_with(adaptive(), &input, 317);
        assert_eq!(split, frames);
        assert_eq!(split_record, record);
        assert_eq!(record, encode(&input, 317).1);

        let scales: Vec<_> = frames
            .iter()
            .map(|frame| {
                let (_, decoded) = parse_frame(frame);
                let mut scales = decoded.scale_factors.into_iter().flatten();
                let first = scales.next();
                assert!(
                    scales.all(|sf| Some(sf) == first),
                    "一个块内各非零频带共用比例因子"
                );
                first
            })
            .collect();
        assert!(scales.get(1).copied().flatten().expect("强脉冲") > 100);
        assert_eq!(scales.get(2), Some(&None), "相邻两跳均静音");
        assert_eq!(scales.get(3), Some(&Some(100)), "末采样进入补零长块");
        assert_eq!(scales.get(4), Some(&Some(100)), "重叠尾部仍含末采样");
        assert_eq!(scales.get(5), Some(&None), "排空尾帧");
    }

    /// 第 4 个输出跳步只在最后 67 个采样起音。第 5 个长块的精度决定起音前的量化噪声。
    fn late_onset() -> Vec<f32> {
        let mut input = vec![0.0; 8 * 2048 + 317];
        let mut state = 7_u32;
        for sample in input.iter_mut().skip(4 * 2048 + 1981).take(1200) {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let high = u16::try_from(state >> 16).expect("高 16 位");
            *sample = (f32::from(high) - 32768.0) / 131072.0;
        }
        input
    }

    #[test]
    fn refinement_changes_the_overlapping_block_and_is_chunk_independent() {
        let input = late_onset();
        let cfg = MonoConfig {
            scale_factor: 136,
            ..CONFIG
        };
        let baseline = encode_with(MonoEncoder::new_block_adaptive(cfg).unwrap(), &input, 2048);
        let refined = || MonoEncoder::new_locally_refined(cfg).unwrap();
        let (frames, record) = encode_with(refined(), &input, input.len());
        assert_eq!(record, baseline.1);
        let changed: Vec<_> = frames
            .iter()
            .zip(&baseline.0)
            .enumerate()
            .filter_map(|(i, (a, b))| (a != b).then_some(i))
            .collect();
        assert_eq!(changed, [5]);
        let (_, decoded) = parse_frame(frames.get(5).unwrap());
        assert_eq!(
            decoded.scale_factors.into_iter().flatten().next(),
            Some(131)
        );
        // 这一同步帧序列经 ADR-0003 的两台独立解码器复测，第 4 跳的频带误差均通过。
        let mut hash = Sha256::new();
        for frame in &frames {
            hash.update(write_sync_frame(frame).unwrap());
        }
        assert_eq!(
            format!("{:x}", hash.finalize()),
            "a48380362bcbc9150a2c9f866336e6b80f82f660e1f8c071b850f5c8d862aacf"
        );
        assert_eq!(encode_with(refined(), &input, 317), (frames, record));
    }

    #[test]
    fn refinement_obeys_the_raw_frame_budget() {
        let input = late_onset();
        let cfg = MonoConfig {
            scale_factor: 136,
            ..CONFIG
        };
        let (base, _) = encode_with(MonoEncoder::new_block_adaptive(cfg).unwrap(), &input, 2048);
        let limit = base.iter().map(Vec::len).max().unwrap();
        let bounded = MonoConfig {
            frame_limit_bytes: limit,
            ..cfg
        };
        let (frames, _) = encode_with(
            MonoEncoder::new_locally_refined(bounded).unwrap(),
            &input,
            2048,
        );
        assert!(frames.iter().all(|f| f.len() <= limit));
        assert_eq!(frames.get(5), base.get(5));
        let mut too_small = MonoEncoder::new_locally_refined(MonoConfig {
            frame_limit_bytes: 1,
            ..cfg
        })
        .unwrap();
        assert!(matches!(
            too_small.push(&[0.0; 2048]),
            Err(Error::CapacityExceeded { .. })
        ));
    }

    #[test]
    fn refinement_delivers_in_order_and_drains_only_the_required_frames() {
        let mut encoder = MonoEncoder::new_locally_refined(CONFIG).unwrap();
        assert!(encoder.push(&[0.0; 4 * 2048]).unwrap().is_empty());
        assert_eq!(encoder.frames_written(), 0);
        assert_eq!(encoder.push(&[0.0; 2048]).unwrap().len(), 1);
        assert_eq!(encoder.frames_written(), 1);
        let (tail, record) = encoder.finish().unwrap();
        assert_eq!((tail.len(), record.frames), (6, 7));
        for (n, expected) in [(0, 0), (1, 2), (704, 2), (705, 3), (2049, 3)] {
            let mut encoder = MonoEncoder::new_locally_refined(CONFIG).unwrap();
            assert!(encoder.push(&vec![0.0; n]).unwrap().is_empty());
            let (frames, record) = encoder.finish().unwrap();
            assert_eq!(
                (frames.len(), record.frames, record.input_samples),
                (expected, expected as u64, n as u64)
            );
        }
    }

    #[test]
    fn finish_into_preserves_the_frames_returned_by_push() {
        // 第 0 帧静音，末采样落在排空的第 1、2 帧。
        let mut pcm = [0.0; 2148];
        *pcm.last_mut().expect("输入非空") = 0.5;
        let (expected, _) = encode(&pcm, 4096);
        let mut encoder = MonoEncoder::new(CONFIG).expect("配置合法");
        let mut frames = encoder.push(&pcm).expect("应能编码");
        let record = encoder.finish_into(&mut frames).expect("应能编码");
        assert_eq!((frames.len(), record.frames), (3, 3));
        assert_eq!(frames, expected);

        // 帧长上限只容得下静音帧时，排空的第 1 帧失败。已写出的第 0 帧保留，长度即失败的帧号。
        let silent = expected.first().expect("第 0 帧").len();
        let config = MonoConfig {
            frame_limit_bytes: silent,
            ..CONFIG
        };
        let mut encoder = MonoEncoder::new(config).expect("配置合法");
        let mut frames = encoder.push(&pcm).expect("第 0 帧放得下");
        assert!(matches!(
            encoder.finish_into(&mut frames),
            Err(Error::CapacityExceeded { .. })
        ));
        assert_eq!(frames.len(), 1);
    }

    #[test]
    fn finish_into_keeps_a_tail_frame_when_the_next_one_fails() {
        // 输入比一个跳步少一个采样，所有帧都由排空写出。末采样的脉冲使第 1 帧比第 0 帧长。
        let mut pcm = [0.0; 2047];
        *pcm.last_mut().expect("输入非空") = 0.5;
        let (reference, _) = encode(&pcm, LONG_BLOCK_LINES);
        let first_tail = reference.first().expect("第 0 帧");
        let mut encoder = MonoEncoder::new(MonoConfig {
            frame_limit_bytes: first_tail.len(),
            ..CONFIG
        })
        .expect("配置合法");
        let mut frames = encoder.push(&pcm).expect("采样合法");
        assert!(frames.is_empty());
        assert!(matches!(
            encoder.finish_into(&mut frames),
            Err(Error::CapacityExceeded { .. })
        ));
        assert_eq!(frames.as_slice(), core::slice::from_ref(first_tail));
    }

    /// ADR-0003 实测向量。输入末采样为 i16 的 26213，两个封装的哈希固定电平、帧顺序和编辑区间。
    /// MP4 的样本条目按 ADR-0006 写出。当时实测的 MP4 只在 `channelcount` 与 `dac4` 内容上不同，其哈希见 ADR-0003。
    #[test]
    fn reproduces_the_reference_decoded_boundary_impulse() {
        let mut pcm = [0.0; 2049];
        *pcm.last_mut().expect("输入非空") = 26_213.0 / 32_768.0;
        let (frames, record) = encode(&pcm, 2048);
        let mut sync = Sha256::new();
        for frame in &frames {
            sync.update(write_sync_frame(frame).expect("同步帧"));
        }
        assert_eq!(
            format!("{:x}", sync.finalize()),
            "7d09e4513b5844089f422e6d8c04c18745a61df863661f29502ec5d8f41bb9fe"
        );
        let mp4 = write_mp4(
            &frames,
            EditWindow {
                delay: record.delay,
                samples: record.input_samples,
            },
        )
        .expect("MP4");
        assert_eq!(
            format!("{:x}", Sha256::digest(mp4)),
            "71fe02d42711cd78c62e969fd3cefb3882b7499f995a716f931a8a5837714820"
        );
    }

    #[test]
    fn rejects_non_finite_samples_with_their_position() {
        let mut input = pcm(3000);
        *input.get_mut(2500).expect("采样序号") = f32::NAN;
        let mut encoder = MonoEncoder::new(CONFIG).expect("配置合法");
        assert_eq!(
            encoder
                .push(input.get(..2000).expect("片段"))
                .map(|frames| frames.len()),
            Ok(0)
        );
        assert_eq!(
            encoder.push(input.get(2000..).expect("片段")),
            Err(Error::NonFiniteSample { sample: 2500 })
        );
    }

    #[test]
    fn reports_the_frame_whose_spectrum_does_not_fit() {
        let input = pcm(2048);
        for new_encoder in [
            MonoEncoder::new,
            MonoEncoder::new_block_adaptive,
            MonoEncoder::new_locally_refined,
        ] {
            // 比例因子 0 的步长为 2^-25，该块的谱峰超出 8191。
            let mut encoder = new_encoder(MonoConfig {
                scale_factor: 0,
                ..CONFIG
            })
            .expect("配置合法");
            assert!(matches!(
                encoder.push(&input),
                Err(Error::QuantizedLineOutOfRange {
                    scale_factor: 0,
                    ..
                })
            ));
            assert_eq!(encoder.frames_written(), 0);

            let mut encoder = new_encoder(MonoConfig {
                frame_limit_bytes: 32,
                ..CONFIG
            })
            .expect("配置合法");
            assert!(matches!(
                encoder.push(&input),
                Err(Error::CapacityExceeded { .. })
            ));
            assert_eq!(encoder.frames_written(), 0);
        }
    }

    /// 用按规范语法写的读取器解出各帧，按 `TS103190-1:v1.4.1:5.1.3.2` 重建谱线，再经 Pseudocode 60–64 的 IMDCT
    /// 与重叠相加，换回归一化 PCM 后按 2048 个采样的 MDCT 延迟比较。
    /// 这是同源的一致性检查。20 dB 的门限只用于发现缩放、分块或符号错误，不是 ADR-0003 第 12 条的音频门限。
    #[test]
    fn decoded_pcm_follows_the_input_after_the_mdct_delay() {
        let input = pcm(6000);
        let (frames, _) = encode(&input, input.len());
        let mut decoder = ReferenceDecoder::new();
        let mut output = Vec::new();
        for frame in &frames {
            let (_, decoded) = parse_frame(frame);
            let mut lines = [0.0; LONG_BLOCK_LINES];
            for (band, scale) in decoded.scale_factors.iter().enumerate() {
                let Some(scale) = scale else { continue };
                let exponent = f64::from(i32::try_from(*scale).expect("比例因子")) - 100.0;
                let gain = libm::pow(2.0, 0.25 * exponent);
                let range = band_range(band);
                let targets = lines.get_mut(range.clone()).expect("谱线范围");
                let values = decoded.quantized.get(range).expect("谱线范围");
                for (line, value) in targets.iter_mut().zip(values) {
                    let magnitude = libm::pow(f64::from(value.unsigned_abs()), 4.0 / 3.0);
                    *line = gain * f64::from(value.signum()) * magnitude;
                }
            }
            output.extend(decoder.decode(&lines).into_iter().map(|y| y / 32_768.0));
        }
        let delayed = output
            .get(2048..add(2048, input.len()))
            .expect("输出覆盖 [2048, 2048 + N)");
        let signal: f64 = input.iter().map(|&x| f64::from(x) * f64::from(x)).sum();
        let error: f64 = delayed
            .iter()
            .zip(&input)
            .map(|(y, &x)| (y - f64::from(x)) * (y - f64::from(x)))
            .sum();
        let snr = 10.0 * libm::log10(signal / error);
        assert!(snr > 20.0, "{snr} dB");
    }

    /// 按 Pseudocode 65、66 的 QMF 分析与合成，中间保留 `history` 个时隙，返回输出。
    pub(crate) fn qmf_round_trip(input: &[f64], history: usize, bands: usize) -> Vec<f64> {
        let window = |n: usize| *QWIN.get(n).expect("窗系数");
        let to_f64 = |value: usize| f64::from(u32::try_from(value).expect("不溢出"));
        // 分析用 exp(j·π/128·(sb + 0.5)·(2n − 1))，合成用 exp(j·π/128·(sb + 0.5)·(2n − 255))。
        let phase = |sb: usize, offset: f64, n: usize| {
            let angle = PI / 128.0 * (to_f64(sb) + 0.5) * (2.0 * to_f64(n) - offset);
            (libm::cos(angle), libm::sin(angle))
        };
        let analysis_phase: Vec<Vec<(f64, f64)>> = (0..64)
            .map(|sb| (0..128).map(|n| phase(sb, 1.0, n)).collect())
            .collect();
        let synthesis_phase: Vec<Vec<(f64, f64)>> = (0..128)
            .map(|n| (0..64).map(|sb| phase(sb, 255.0, n)).collect())
            .collect();
        let mut analysis = vec![0.0; 640];
        let mut synthesis = vec![0.0; 1280];
        let mut delay_line: Vec<Vec<(f64, f64)>> = vec![vec![(0.0, 0.0); 64]; history];
        let mut output = Vec::with_capacity(input.len());
        let (slots, rest) = input.as_chunks::<64>();
        assert!(rest.is_empty(), "输入应为整数个时隙");
        for slot in slots {
            // 移入 64 个新采样，最新的在最前（Pseudocode 65）。
            analysis.rotate_right(64);
            for (target, sample) in analysis.iter_mut().zip(slot.iter().rev()) {
                *target = *sample;
            }
            let u: Vec<f64> = (0..128)
                .map(|n| {
                    (0..5)
                        .map(|k| {
                            let index = add(n, mul(k, 128));
                            at(&analysis, index) * window(index)
                        })
                        .sum()
                })
                .collect();
            let subbands: Vec<(f64, f64)> = analysis_phase
                .iter()
                .map(|row| {
                    u.iter()
                        .zip(row)
                        .fold((0.0, 0.0), |(re, im), (value, (c, s))| {
                            (re + value * c, im + value * s)
                        })
                })
                .collect();
            delay_line.push(subbands);
            let delayed = delay_line.remove(0);
            // Pseudocode 66：取实部并除以 64。
            synthesis.rotate_right(128);
            for (target, row) in synthesis.iter_mut().zip(&synthesis_phase) {
                *target = delayed
                    .iter()
                    .zip(row)
                    .take(bands)
                    .fold(0.0, |total, ((re, im), (c, s))| {
                        total + (re * c - im * s) / 64.0
                    });
            }
            let mut g = vec![0.0; 640];
            for n in 0..5 {
                for sb in 0..64 {
                    *g.get_mut(add(mul(128, n), sb)).expect("下标") =
                        at(&synthesis, add(mul(256, n), sb));
                    *g.get_mut(add(add(mul(128, n), 64), sb)).expect("下标") =
                        at(&synthesis, add(add(mul(256, n), 192), sb));
                }
            }
            for sb in 0..64 {
                let sample = (0..10)
                    .map(|n| {
                        let index = add(mul(64, n), sb);
                        at(&g, index) * window(index)
                    })
                    .sum();
                output.push(sample);
            }
        }
        output
    }

    fn at(values: &[f64], index: usize) -> f64 {
        *values.get(index).expect("下标在范围内")
    }

    /// QMF 分析与合成本身延迟 577 个采样，加上 6 个时隙的历史共 961 个，与脉冲位置无关。
    #[test]
    fn qmf_path_delays_by_961_samples() {
        for (position, history, delay) in [(0, 0, 577), (63, 0, 577), (1000, 6, 961), (64, 6, 961)]
        {
            let mut input = vec![0.0; mul(64, 40)];
            *input.get_mut(position).expect("采样序号") = 1.0;
            let output = qmf_round_trip(&input, history, 64);
            let (peak, value) = output
                .iter()
                .enumerate()
                .max_by(|a, b| a.1.abs().total_cmp(&b.1.abs()))
                .expect("输出非空");
            assert_eq!(peak, add(position, delay), "脉冲位于 {position}");
            assert!((value - 1.0).abs() < 1e-4, "峰值 {value}");
            let others = output
                .iter()
                .enumerate()
                .filter(|(index, _)| *index != peak)
                .map(|(_, sample)| sample.abs())
                .fold(0.0, f64::max);
            assert!(others < 1e-3, "其余采样 {others}");
        }
    }
}
