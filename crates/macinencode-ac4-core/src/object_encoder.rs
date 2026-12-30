//! 直接对象编码器：把 1 或 2 路 48 kHz 单声道 PCM 和对象元数据编成直接编码对象的 `raw_ac4_frame`（ADR-0004）。
//!
//! 每个对象本体沿用单声道路径（ADR-0004 第 3 条）：第 i 帧的长块覆盖输入 `[(i − 1) × 2048, (i + 1) × 2048)`，
//! 按块自适应比例因子量化，上限为配置的比例因子。同一 PCM 下，单对象帧的音频子流与
//! [`crate::MonoEncoder::new_block_adaptive`] 写出的音频子流逐字节相同。
//!
//! 元数据在构造时由 [`ObjectSchedule`] 一次校验并排块，第 i 帧写入 [`ObjectSchedule::frame`] 给出的 OAMD。
//! 帧数和本体延迟与单声道相同：输入结束时补零并排空重叠，写足覆盖解码输出 `[D, D + N)` 的帧。

use crate::asf::block_scale_factor;
use crate::bits::BitWriter;
use crate::encoder::MONO_DELAY;
use crate::error::{Error, Result};
use crate::frame::{LongFrameSpectrum, SequenceCounter, write_object_frame};
use crate::mdct::{LONG_BLOCK_LINES, LONG_BLOCK_WINDOW, LongFrameMdct};
use crate::scene::{FRAME_ORIGIN, GainRamps, ObjectMetadata, ObjectSchedule};

/// 首个分析窗相对输入采样 0 的起点，与单声道相同。
const FIRST_WINDOW_START: i64 = -2048;

/// 每帧的输入采样数。
const HOP: u64 = 2048;

/// 归一化 PCM 的 1.0 满幅对应 32768 个 ASF 时域幅度单位，与单声道相同。
const ASF_UNITS_PER_FULL_SCALE: f64 = 32_768.0;

/// 直接对象的编码设置。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DirectObjectConfig {
    /// 块自适应比例因子的上限。ADR-0004 第 3 条沿用单声道的验收配置 160 和 136。
    pub scale_factor: u8,
    /// 单个 `raw_ac4_frame` 的字节上限。
    pub frame_limit_bytes: usize,
    /// 增益渐变的写法。
    pub gain_ramps: GainRamps,
}

/// 编码结果的时间记录（ADR-0002 第 1 条、ADR-0004 第 6 条）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DirectObjectRecord {
    /// 首个分析窗相对输入采样 0 的起点。
    pub first_window_start: i64,
    /// 对象本体的总延迟 `D`，与单声道相同。
    pub delay: u64,
    /// 帧原点 `Δ`：第 k 帧的 OAMD 帧内偏移从输入采样 `k × 2048 + Δ` 起算。
    pub frame_origin: i64,
    /// 每个对象的输入采样数 `N`。
    pub input_samples: u64,
    /// 写出的帧数。
    pub frames: u64,
}

/// 一个对象本体的长块缓冲。
#[derive(Debug)]
struct Essence {
    /// 当前长块的前半，即上一帧的输入。
    previous: Box<[f64; LONG_BLOCK_LINES]>,
    /// 当前帧的输入。
    current: Box<[f64; LONG_BLOCK_LINES]>,
}

/// 直接对象编码器。用 [`DirectObjectEncoder::push`] 按对象顺序送入等长的 PCM 片段，最后调用 [`DirectObjectEncoder::finish`]。
///
/// 任一调用返回错误后，编码器的状态不再对应已送入的输入，应当丢弃；此前返回的帧仍然有效。
#[derive(Debug)]
pub struct DirectObjectEncoder {
    config: DirectObjectConfig,
    schedule: ObjectSchedule,
    mdct: LongFrameMdct,
    essences: Vec<Essence>,
    /// 当前帧已填入的采样数，各对象相同。
    filled: usize,
    counter: SequenceCounter,
    input_samples: u64,
    frames: u64,
}

impl DirectObjectEncoder {
    /// 按 `config` 和每个对象的元数据构造编码器。`objects` 的顺序即对象在帧中的顺序。
    ///
    /// # Errors
    ///
    /// - 对象数不是 1 或 2：[`Error::UnsupportedObjectCount`]。
    /// - 元数据超出能力描述或无法排块：[`Error::Metadata`]。
    /// - `frame_limit_bytes` 换算成位数时溢出：[`Error::CapacityTooLarge`]。
    pub fn new(config: DirectObjectConfig, objects: &[ObjectMetadata]) -> Result<Self> {
        BitWriter::new(config.frame_limit_bytes)?;
        let schedule = ObjectSchedule::new(objects, config.gain_ramps)?;
        let essences = objects
            .iter()
            .map(|_| Essence {
                previous: Box::new([0.0; LONG_BLOCK_LINES]),
                current: Box::new([0.0; LONG_BLOCK_LINES]),
            })
            .collect();
        Ok(Self {
            config,
            schedule,
            mdct: LongFrameMdct::new(),
            essences,
            filled: 0,
            counter: SequenceCounter::FIRST,
            input_samples: 0,
            frames: 0,
        })
    }

    /// 对象数。
    #[must_use]
    pub fn objects(&self) -> usize {
        self.essences.len()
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

    /// 送入一段归一化 PCM（1.0 为数字满幅），每个对象一段，长度相同。返回这段输入完成的帧，可能为空。
    ///
    /// # Errors
    ///
    /// - 片段数与对象数不同，或片段长度不同：[`Error::ObjectInputMismatch`]。
    /// - 采样不是有限值：[`Error::NonFiniteObjectSample`]。
    /// - 量化或写帧出错：见 [`LongFrameSpectrum::quantize`] 与 [`write_object_frame`]。
    pub fn push(&mut self, samples: &[&[f32]]) -> Result<Vec<Vec<u8>>> {
        let objects = self.essences.len();
        let length = samples.first().map_or(0, |pcm| pcm.len());
        if samples.len() != objects || samples.iter().any(|pcm| pcm.len() != length) {
            return Err(Error::ObjectInputMismatch {
                objects,
                slices: samples.len(),
            });
        }
        let mut frames = Vec::new();
        let mut offset = 0;
        while offset < length {
            let take = LONG_BLOCK_LINES
                .saturating_sub(self.filled)
                .min(length.saturating_sub(offset));
            let end = offset.saturating_add(take);
            for (object, (essence, pcm)) in self.essences.iter_mut().zip(samples).enumerate() {
                let piece = pcm.get(offset..end).expect("片段长度已核对");
                let slots = essence.current.iter_mut().skip(self.filled);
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
            self.filled = self.filled.saturating_add(take);
            self.input_samples = self
                .input_samples
                .saturating_add(u64::try_from(take).unwrap_or(u64::MAX));
            offset = end;
            if self.filled == LONG_BLOCK_LINES {
                frames.push(self.encode_frame()?);
            }
        }
        Ok(frames)
    }

    /// 结束输入：补零并排空重叠，写足覆盖解码输出 `[D, D + N)` 的帧。没有输入时不写帧。
    ///
    /// # Errors
    ///
    /// - 有事件起点不在输入范围内：[`Error::Metadata`]。
    /// - 量化或写帧出错：见 [`LongFrameSpectrum::quantize`] 与 [`write_object_frame`]。
    pub fn finish(self) -> Result<(Vec<Vec<u8>>, DirectObjectRecord)> {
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
    pub fn finish_into(mut self, frames: &mut Vec<Vec<u8>>) -> Result<DirectObjectRecord> {
        self.check_events_within(self.input_samples)?;
        let needed = if self.input_samples == 0 {
            0
        } else {
            MONO_DELAY.saturating_add(self.input_samples).div_ceil(HOP)
        };
        while self.frames < needed {
            for essence in &mut self.essences {
                for slot in essence.current.iter_mut().skip(self.filled) {
                    *slot = 0.0;
                }
            }
            frames.push(self.encode_frame()?);
        }
        Ok(DirectObjectRecord {
            first_window_start: FIRST_WINDOW_START,
            delay: MONO_DELAY,
            frame_origin: FRAME_ORIGIN,
            input_samples: self.input_samples,
            frames: self.frames,
        })
    }

    /// 用每个对象上一帧和当前帧的输入组成长块，编码成一帧。
    fn encode_frame(&mut self) -> Result<Vec<u8>> {
        let mut spectra = Vec::with_capacity(self.essences.len());
        for essence in &self.essences {
            let mut block = [0.0; LONG_BLOCK_WINDOW];
            let (first, second) = block.split_at_mut(LONG_BLOCK_LINES);
            first.copy_from_slice(essence.previous.as_slice());
            second.copy_from_slice(essence.current.as_slice());
            let lines = self.mdct.forward(&block);
            let scale_factor = block_scale_factor(&lines, self.config.scale_factor);
            spectra.push(LongFrameSpectrum::quantize(&lines, scale_factor)?);
        }
        let oamd = self.schedule.frame(self.frames);
        let frame =
            write_object_frame(self.counter, &spectra, &oamd, self.config.frame_limit_bytes)?;
        for essence in &mut self.essences {
            core::mem::swap(&mut essence.previous, &mut essence.current);
        }
        self.filled = 0;
        self.counter = self.counter.next();
        self.frames = self.frames.saturating_add(1);
        Ok(frame)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MonoConfig;
    use crate::asf::tests::parse_frame;
    use crate::encoder::MonoEncoder;
    use crate::error::MetadataIssue;
    use crate::oamd::write_oamd_substream;
    use crate::scene::{Event, RoomPosition, Timeline};

    const CONFIG: DirectObjectConfig = DirectObjectConfig {
        scale_factor: 160,
        frame_limit_bytes: 16_384,
        gain_ramps: GainRamps::RSteps,
    };

    const LEFT_FRONT: RoomPosition = RoomPosition {
        x: -1.0,
        y: 1.0,
        z: 0.0,
    };

    /// presentation 子流在单声道和直接对象中都是 3 字节，内容相同。
    const PRESENTATION_BYTES: usize = 3;

    fn fixed(position: RoomPosition, gain_db: f64) -> ObjectMetadata {
        ObjectMetadata {
            position: Timeline::fixed(position),
            gain_db: Timeline::fixed(gain_db),
        }
    }

    /// 确定性的测试 PCM：正弦加伪随机噪声，幅度不超过 0.9。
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
                (0.6 * tone + 0.3 * noise) as f32
            })
            .collect()
    }

    fn encode(
        objects: &[ObjectMetadata],
        inputs: &[Vec<f32>],
        chunk: usize,
    ) -> (Vec<Vec<u8>>, DirectObjectRecord) {
        let mut encoder = DirectObjectEncoder::new(CONFIG, objects).expect("配置合法");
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

    /// 单声道块自适应编码同一输入，返回每帧的音频子流。
    fn mono_audio_substreams(input: &[f32]) -> Vec<Vec<u8>> {
        let config = MonoConfig {
            scale_factor: CONFIG.scale_factor,
            frame_limit_bytes: CONFIG.frame_limit_bytes,
        };
        let mut encoder = MonoEncoder::new_block_adaptive(config).expect("配置合法");
        let mut frames = encoder.push(input).expect("应能编码");
        frames.extend(encoder.finish().expect("应能编码").0);
        frames
            .iter()
            .map(|frame| {
                let (audio_bytes, _) = parse_frame(frame);
                let end = frame.len().saturating_sub(PRESENTATION_BYTES);
                frame
                    .get(end.saturating_sub(audio_bytes)..end)
                    .expect("音频子流在帧内")
                    .to_vec()
            })
            .collect()
    }

    /// 按 TOC 之后的子流顺序从帧尾切出各对象的音频子流和 OAMD 子流，presentation 子流与单声道相同。
    fn split_tail<'a>(
        frame: &'a [u8],
        audio_sizes: &[usize],
        oamd: usize,
    ) -> (Vec<&'a [u8]>, &'a [u8]) {
        let presentation = frame.len().saturating_sub(PRESENTATION_BYTES);
        assert_eq!(
            frame.get(presentation..),
            Some([0x7c, 0x04, 0x00].as_slice())
        );
        let oamd_start = presentation.saturating_sub(oamd);
        let mut end = oamd_start;
        let mut audio: Vec<&[u8]> = audio_sizes
            .iter()
            .rev()
            .map(|&size| {
                let start = end.saturating_sub(size);
                let piece = frame.get(start..end).expect("音频子流在帧内");
                end = start;
                piece
            })
            .collect();
        audio.reverse();
        (
            audio,
            frame
                .get(oamd_start..presentation)
                .expect("OAMD 子流在帧内"),
        )
    }

    #[test]
    fn single_object_audio_matches_the_mono_block_adaptive_substream() {
        let input = pcm(7000, 7, 997.0);
        let objects = [fixed(LEFT_FRONT, 0.0)];
        let (frames, record) = encode(&objects, core::slice::from_ref(&input), 1000);
        let expected = mono_audio_substreams(&input);
        assert_eq!(frames.len(), expected.len());
        let schedule = ObjectSchedule::new(&objects, CONFIG.gain_ramps).expect("应能排块");
        for (k, (frame, audio)) in frames.iter().zip(&expected).enumerate() {
            let oamd = write_oamd_substream(&schedule.frame(k as u64), 64).expect("OAMD");
            let (substreams, written) = split_tail(frame, &[audio.len()], oamd.len());
            assert_eq!(substreams, [audio.as_slice()], "第 {k} 帧的音频子流");
            assert_eq!(written, oamd.as_slice(), "第 {k} 帧的 OAMD 子流");
        }
        assert_eq!(
            record,
            DirectObjectRecord {
                first_window_start: -2048,
                delay: 3392,
                frame_origin: -2048,
                input_samples: 7000,
                frames: 6,
            }
        );
    }

    #[test]
    fn each_object_carries_its_own_essence() {
        let inputs = [pcm(5000, 7, 997.0), pcm(5000, 11, 5000.0)];
        let objects = [
            fixed(LEFT_FRONT, 0.0),
            ObjectMetadata {
                position: Timeline::fixed(RoomPosition {
                    x: 1.0,
                    y: 1.0,
                    z: 0.0,
                }),
                gain_db: Timeline {
                    initial: -6.0,
                    events: vec![Event {
                        sample: 2048,
                        duration: 0,
                        target: 0.0,
                    }],
                },
            },
        ];
        let (frames, _) = encode(&objects, &inputs, 2048);
        let first = mono_audio_substreams(inputs.first().expect("对象 0"));
        let second = mono_audio_substreams(inputs.get(1).expect("对象 1"));
        let schedule = ObjectSchedule::new(&objects, CONFIG.gain_ramps).expect("应能排块");
        for (k, frame) in frames.iter().enumerate() {
            let audio = [
                first.get(k).expect("对象 0 的帧"),
                second.get(k).expect("对象 1 的帧"),
            ];
            let oamd = write_oamd_substream(&schedule.frame(k as u64), 64).expect("OAMD");
            let (substreams, written) = split_tail(frame, &audio.map(Vec::len), oamd.len());
            assert_eq!(substreams, audio.map(Vec::as_slice), "第 {k} 帧");
            assert_eq!(written, oamd.as_slice(), "第 {k} 帧");
        }
    }

    /// 整段送入与任意切分送入的结果逐位相同（ADR-0002 第 6 条）。
    #[test]
    fn output_does_not_depend_on_chunking() {
        let inputs = vec![pcm(6000, 3, 440.0), pcm(6000, 5, 2000.0)];
        let objects = [fixed(LEFT_FRONT, 0.0), fixed(LEFT_FRONT, -12.0)];
        let whole = encode(&objects, &inputs, 6000);
        for chunk in [1, 7, 2047, 2048, 2049] {
            assert_eq!(encode(&objects, &inputs, chunk), whole, "片段长度 {chunk}");
        }
    }

    #[test]
    fn frames_cover_the_delayed_input() {
        for (samples, frames) in [(0, 0), (1, 2), (704, 2), (705, 3), (10_000, 7)] {
            let (encoded, record) = encode(&[fixed(LEFT_FRONT, 0.0)], &[vec![0.0; samples]], 999);
            assert_eq!(encoded.len(), frames, "{samples} 个输入采样");
            assert_eq!(record.frames, frames as u64);
        }
    }

    #[test]
    fn finish_into_preserves_the_frames_returned_by_push() {
        // 第 0 帧静音，末采样落在排空的第 1、2 帧。
        let objects = [fixed(LEFT_FRONT, 0.0)];
        let mut input = vec![0.0_f32; 2148];
        *input.last_mut().expect("输入非空") = 0.5;
        let (expected, _) = encode(&objects, &[input.clone()], 4096);
        let mut encoder = DirectObjectEncoder::new(CONFIG, &objects).expect("配置合法");
        let mut frames = encoder.push(&[&input]).expect("应能编码");
        let record = encoder.finish_into(&mut frames).expect("应能编码");
        assert_eq!((frames.len(), record.frames), (3, 3));
        assert_eq!(frames, expected);

        // 帧长上限只容得下静音帧时，排空的第 1 帧失败。已写出的第 0 帧保留，长度即失败的帧号。
        let silent = expected.first().expect("第 0 帧").len();
        let config = DirectObjectConfig {
            frame_limit_bytes: silent,
            ..CONFIG
        };
        let mut encoder = DirectObjectEncoder::new(config, &objects).expect("配置合法");
        let mut frames = encoder.push(&[&input]).expect("第 0 帧放得下");
        assert!(matches!(
            encoder.finish_into(&mut frames),
            Err(Error::CapacityExceeded { .. })
        ));
        assert_eq!(frames.len(), 1);
    }

    #[test]
    fn finish_into_keeps_a_tail_frame_when_the_next_one_fails() {
        // 输入比一个跳步少一个采样，所有帧都由排空写出。末采样的脉冲使第 1 帧比第 0 帧长。
        let objects = [fixed(LEFT_FRONT, 0.0)];
        let mut input = vec![0.0_f32; 2047];
        *input.last_mut().expect("输入非空") = 0.5;
        let (reference, _) = encode(&objects, &[input.clone()], LONG_BLOCK_LINES);
        let first_tail = reference.first().expect("第 0 帧");
        let config = DirectObjectConfig {
            frame_limit_bytes: first_tail.len(),
            ..CONFIG
        };
        let mut encoder = DirectObjectEncoder::new(config, &objects).expect("配置合法");
        let mut frames = encoder.push(&[&input]).expect("采样合法");
        assert!(frames.is_empty());
        assert!(matches!(
            encoder.finish_into(&mut frames),
            Err(Error::CapacityExceeded { .. })
        ));
        assert_eq!(frames.as_slice(), core::slice::from_ref(first_tail));
    }

    #[test]
    fn inputs_are_checked() {
        let objects = [fixed(LEFT_FRONT, 0.0), fixed(LEFT_FRONT, 0.0)];
        let mut encoder = DirectObjectEncoder::new(CONFIG, &objects).expect("配置合法");
        assert_eq!(encoder.objects(), 2);
        let samples = [0.0_f32; 4];
        assert_eq!(
            encoder.push(&[&samples]),
            Err(Error::ObjectInputMismatch {
                objects: 2,
                slices: 1
            })
        );
        assert_eq!(
            encoder.push(&[&samples, &samples[..3]]),
            Err(Error::ObjectInputMismatch {
                objects: 2,
                slices: 2
            })
        );
        let mut encoder = DirectObjectEncoder::new(CONFIG, &objects).expect("配置合法");
        assert!(
            encoder
                .push(&[&samples, &samples])
                .expect("有限值")
                .is_empty()
        );
        assert_eq!(
            encoder.push(&[&samples, &[0.0, 0.0, f32::NAN, 0.0]]),
            Err(Error::NonFiniteObjectSample {
                object: 1,
                sample: 6
            })
        );
        assert_eq!(
            DirectObjectEncoder::new(CONFIG, &[]).map(|_| ()),
            Err(Error::UnsupportedObjectCount { objects: 0, max: 2 })
        );
    }

    #[test]
    fn events_after_the_input_are_reported_at_the_end() {
        let objects = [ObjectMetadata {
            position: Timeline::fixed(LEFT_FRONT),
            gain_db: Timeline {
                initial: 0.0,
                events: vec![Event {
                    sample: 3000,
                    duration: 0,
                    target: -6.0,
                }],
            },
        }];
        let mut encoder = DirectObjectEncoder::new(CONFIG, &objects).expect("配置合法");
        encoder.push(&[&[0.0; 3000]]).expect("应能编码");
        assert_eq!(
            encoder.finish().map(|_| ()),
            Err(Error::Metadata {
                object: 0,
                sample: 3000,
                issue: MetadataIssue::EventAfterInput
            })
        );
    }
}
