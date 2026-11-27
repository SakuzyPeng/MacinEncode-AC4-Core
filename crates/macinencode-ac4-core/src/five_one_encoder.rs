//! 声道式 5.1 编码器：把六路 48 kHz PCM 编成 ADR-0005 的 `raw_ac4_frame`。
//!
//! 输入依次是 L、R、C、LFE、Ls、Rs（ADR-0005 第 7 条）。每个声道沿用 M1 的单声道路径：第 i 帧的长块覆盖输入
//! `[(i − 1) × 2048, (i + 1) × 2048)`，首块之前和输入末尾之后补零，按块自适应比例因子量化，上限为配置的比例因子。
//! 同一 PCM 下，各全带声道的 `sf_info` 和 `sf_data` 与 [`crate::M1Encoder::new_block_adaptive`] 写出的逐位相同，
//! 帧数和 MP4 轨道的裁剪量 `D` 也与 M1 相同。
//!
//! LFE 按 ADR-0005 第 4 条处理：
//!
//! - 预检：对与输入有交集的每个分析窗，在输入边界按端点镜像延拓（`x[-1] = x[0]`、`x[N] = x[N − 1]`，
//!   短片段反复延拓），对满幅为 1 的 PCM 取未量化谱 `X`。全带功率 `P = Σ X[k]² / (2M²)`，`M = 2048`；
//!   带外功率 `P_out` 只取第 7 个比例因子带上沿以后的谱线。`P_out > max(0.01 P, 10⁻¹⁰)` 时返回
//!   [`Error::LfeOutOfBand`]。第 i 帧的分析窗在该帧编码前检查。
//! - 编码：仍按补零的长块变换，把上沿以后的谱线置零后再选比例因子和量化，`max_sfb[0]` 因此不超过 7。
//!
//! 上沿是 2048 点变换中第 7 个比例因子带的结束谱线，取自频带偏移表（`TS103190-1:v1.4.1` 表 B.4）。

use std::collections::VecDeque;

use crate::asf::block_scale_factor;
use crate::bits::BitWriter;
use crate::encoder::{M1_DELAY, M1_FIRST_WINDOW_START};
use crate::error::{Error, Power, Result};
use crate::frame::{
    FIVE_ONE_CHANNELS, LFE_MAX_SFB, LongFrameSpectrum, SequenceCounter, write_five_one_frame,
};
use crate::mdct::{LONG_BLOCK_LINES, LONG_BLOCK_WINDOW, LongFrameMdct};
use crate::tables::SFB_OFFSETS;

/// 每帧的输入采样数。
const HOP: u64 = 2048;

/// 归一化 PCM 的 1.0 满幅对应 32768 个 ASF 时域幅度单位，与 M1 相同。
const ASF_UNITS_PER_FULL_SCALE: f64 = 32_768.0;

/// LFE 在输入中的位置。
const LFE: usize = 3;

/// LFE 预检的相对容差，用于容纳分析窗泄漏（ADR-0005 第 4 条的工程选择）。
const LFE_RELATIVE_TOLERANCE: f64 = 0.01;

/// LFE 预检的绝对底限，用于近静音段（ADR-0005 第 4 条的工程选择）。
const LFE_POWER_FLOOR: f64 = 1e-10;

/// 预检保留的最近 LFE 采样数。末尾的镜像延拓最多回溯到 `N − 4095`，再留一个长块的余量。
const LFE_RECENT: usize = 2 * LONG_BLOCK_WINDOW;

/// 功率的归一化因子 `2M²`，`M = 2048`（ADR-0005 第 4 条）。
const POWER_NORM: f64 = 2.0 * 2048.0 * 2048.0;

/// 5.1 的编码设置。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FiveOneConfig {
    /// 块自适应比例因子的上限。ADR-0005 第 7 条沿用 M1 的验收配置 160 和 136。
    pub scale_factor: u8,
    /// 单个 `raw_ac4_frame` 的字节上限。
    pub frame_limit_bytes: usize,
}

/// 编码结果的时间记录（ADR-0002 第 1 条、ADR-0005 第 7 条）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FiveOneRecord {
    /// 首个分析窗相对输入采样 0 的起点，与 M1 相同。
    pub first_window_start: i64,
    /// MP4 编辑列表采用的轨道裁剪量 `D`，以 48 kHz 采样计。各声道共用该时间原点。
    /// 独立解码后的 LFE 脉冲峰位随解码器而异，实测见 ADR-0005。
    pub delay: u64,
    /// 每个声道的输入采样数 `N`。
    pub input_samples: u64,
    /// 写出的帧数。
    pub frames: u64,
}

/// 一个声道的长块缓冲。
#[derive(Debug)]
struct Channel {
    /// 当前长块的前半，即上一帧的输入。
    previous: Box<[f64; LONG_BLOCK_LINES]>,
    /// 当前帧的输入。
    current: Box<[f64; LONG_BLOCK_LINES]>,
}

/// 5.1 编码器。用 [`FiveOneEncoder::push`] 按 L、R、C、LFE、Ls、Rs 送入等长的 PCM 片段，
/// 最后调用 [`FiveOneEncoder::finish`]。
///
/// 任一调用返回错误后，编码器的状态不再对应已送入的输入，应当丢弃；此前返回的帧仍然有效。
#[derive(Debug)]
pub struct FiveOneEncoder {
    config: FiveOneConfig,
    mdct: LongFrameMdct,
    channels: [Channel; FIVE_ONE_CHANNELS],
    lfe_check: LfeBandCheck,
    /// 当前帧已填入的采样数，各声道相同。
    filled: usize,
    counter: SequenceCounter,
    input_samples: u64,
    frames: u64,
}

impl FiveOneEncoder {
    /// 按 `config` 构造编码器。
    ///
    /// # Errors
    ///
    /// `frame_limit_bytes` 换算成位数时溢出：[`Error::CapacityTooLarge`]。
    pub fn new(config: FiveOneConfig) -> Result<Self> {
        BitWriter::new(config.frame_limit_bytes)?;
        Ok(Self {
            config,
            mdct: LongFrameMdct::new(),
            channels: core::array::from_fn(|_| Channel {
                previous: Box::new([0.0; LONG_BLOCK_LINES]),
                current: Box::new([0.0; LONG_BLOCK_LINES]),
            }),
            lfe_check: LfeBandCheck::default(),
            filled: 0,
            counter: SequenceCounter::FIRST,
            input_samples: 0,
            frames: 0,
        })
    }

    /// 已写出的原始帧数。
    #[must_use]
    pub const fn frames_written(&self) -> u64 {
        self.frames
    }

    /// 送入一段归一化 PCM（1.0 为数字满幅），依次是 L、R、C、LFE、Ls、Rs，长度相同。
    /// 返回这段输入完成的帧，可能为空。
    ///
    /// # Errors
    ///
    /// - 片段长度不同：[`Error::ChannelInputMismatch`]。
    /// - 采样不是有限值：[`Error::NonFiniteChannelSample`]。
    /// - LFE 预检不通过：[`Error::LfeOutOfBand`]。
    /// - 量化或写帧出错：见 [`LongFrameSpectrum::quantize`] 与 [`write_five_one_frame`]。
    pub fn push(&mut self, samples: &[&[f32]; FIVE_ONE_CHANNELS]) -> Result<Vec<Vec<u8>>> {
        let [first, ..] = samples;
        let length = first.len();
        if let Some((channel, pcm)) = samples
            .iter()
            .enumerate()
            .find(|(_, pcm)| pcm.len() != length)
        {
            return Err(Error::ChannelInputMismatch {
                channel,
                samples: pcm.len(),
                expected: length,
            });
        }
        let mut frames = Vec::new();
        let mut offset = 0;
        while offset < length {
            let take = LONG_BLOCK_LINES
                .saturating_sub(self.filled)
                .min(length.saturating_sub(offset));
            let end = offset.saturating_add(take);
            for (channel, (buffer, pcm)) in self.channels.iter_mut().zip(samples).enumerate() {
                let piece = pcm.get(offset..end).expect("片段长度已核对");
                let slots = buffer.current.iter_mut().skip(self.filled);
                for (index, (slot, sample)) in slots.zip(piece).enumerate() {
                    if !sample.is_finite() {
                        let index = u64::try_from(index).unwrap_or(u64::MAX);
                        return Err(Error::NonFiniteChannelSample {
                            channel,
                            sample: self.input_samples.saturating_add(index),
                        });
                    }
                    *slot = f64::from(*sample) * ASF_UNITS_PER_FULL_SCALE;
                }
                if channel == LFE {
                    for sample in piece {
                        self.lfe_check.push(f64::from(*sample));
                    }
                }
            }
            self.filled = self.filled.saturating_add(take);
            self.input_samples = self
                .input_samples
                .saturating_add(u64::try_from(take).unwrap_or(u64::MAX));
            offset = end;
            if self.filled == LONG_BLOCK_LINES {
                // 本帧分析窗的输入已经齐全，不需要末尾延拓。
                self.lfe_check.check_next(&self.mdct)?;
                frames.push(self.encode_frame()?);
            }
        }
        Ok(frames)
    }

    /// 结束输入：先检查剩余的 LFE 分析窗，再补零并排空重叠，写足覆盖解码输出 `[D, D + N)` 的帧。
    /// 没有输入时不写帧。
    ///
    /// # Errors
    ///
    /// - LFE 预检不通过：[`Error::LfeOutOfBand`]。
    /// - 量化或写帧出错：见 [`LongFrameSpectrum::quantize`] 与 [`write_five_one_frame`]。
    pub fn finish(self) -> Result<(Vec<Vec<u8>>, FiveOneRecord)> {
        let mut frames = Vec::new();
        let record = self.finish_into(&mut frames)?;
        Ok((frames, record))
    }

    /// 将尾帧追加到 `frames`，成功时返回整次编码的时间记录。
    /// 若写尾帧失败，已成功追加的帧保留。调用方收集了全部前序帧时，此时的长度就是写帧失败的帧号。
    ///
    /// # Errors
    ///
    /// 同 [`Self::finish`]。LFE 预检在追加尾帧前完成，超限帧号见 [`Error::LfeOutOfBand`]。
    pub fn finish_into(mut self, frames: &mut Vec<Vec<u8>>) -> Result<FiveOneRecord> {
        self.lfe_check.finish(&self.mdct)?;
        let needed = if self.input_samples == 0 {
            0
        } else {
            M1_DELAY.saturating_add(self.input_samples).div_ceil(HOP)
        };
        while self.frames < needed {
            for channel in &mut self.channels {
                for slot in channel.current.iter_mut().skip(self.filled) {
                    *slot = 0.0;
                }
            }
            frames.push(self.encode_frame()?);
        }
        Ok(FiveOneRecord {
            first_window_start: M1_FIRST_WINDOW_START,
            delay: M1_DELAY,
            input_samples: self.input_samples,
            frames: self.frames,
        })
    }

    /// 用每个声道上一帧和当前帧的输入组成长块，编码成一帧。
    fn encode_frame(&mut self) -> Result<Vec<u8>> {
        let lfe_lines = lfe_lines();
        let mut spectra = Vec::with_capacity(FIVE_ONE_CHANNELS);
        for (index, channel) in self.channels.iter().enumerate() {
            let mut block = [0.0; LONG_BLOCK_WINDOW];
            let (first, second) = block.split_at_mut(LONG_BLOCK_LINES);
            first.copy_from_slice(channel.previous.as_slice());
            second.copy_from_slice(channel.current.as_slice());
            let mut lines = self.mdct.forward(&block);
            if index == LFE {
                for line in lines.iter_mut().skip(lfe_lines) {
                    *line = 0.0;
                }
            }
            let scale_factor = block_scale_factor(&lines, self.config.scale_factor);
            spectra.push(LongFrameSpectrum::quantize(&lines, scale_factor)?);
        }
        let spectra: [LongFrameSpectrum; FIVE_ONE_CHANNELS] =
            spectra.try_into().expect("每个声道一个谱");
        let frame = write_five_one_frame(self.counter, &spectra, self.config.frame_limit_bytes)?;
        for channel in &mut self.channels {
            core::mem::swap(&mut channel.previous, &mut channel.current);
        }
        self.filled = 0;
        self.counter = self.counter.next();
        self.frames = self.frames.saturating_add(1);
        Ok(frame)
    }
}

/// LFE 可传输的谱线数：第 [`LFE_MAX_SFB`] 个比例因子带的上沿。
fn lfe_lines() -> usize {
    SFB_OFFSETS
        .get(usize::from(LFE_MAX_SFB))
        .map(|&offset| usize::from(offset))
        .expect("频带偏移表覆盖前 7 个频带")
}

/// ADR-0005 第 4 条的 LFE 输入预检，按帧号顺序检查与输入有交集的分析窗。
#[derive(Debug, Default)]
struct LfeBandCheck {
    /// 最近收到的满幅为 1 的 LFE 采样，至多 [`LFE_RECENT`] 个。
    recent: VecDeque<f64>,
    /// 已收到的采样数。
    received: u64,
    /// 下一个待检分析窗的帧号。
    next_window: u64,
}

impl LfeBandCheck {
    fn push(&mut self, sample: f64) {
        if self.recent.len() == LFE_RECENT {
            self.recent.pop_front();
        }
        self.recent.push_back(sample);
        self.received = self.received.saturating_add(1);
    }

    /// 检查下一个分析窗。调用方保证该窗用到的采样都在保留范围内：帧边界时窗内输入齐全，
    /// 结束时延拓只回溯最后 4095 个采样。
    fn check_next(&mut self, mdct: &LongFrameMdct) -> Result<()> {
        let frame = self.next_window;
        let (power, out_of_band) = self.powers(mdct, frame);
        self.next_window = frame.saturating_add(1);
        if out_of_band > (LFE_RELATIVE_TOLERANCE * power).max(LFE_POWER_FLOOR) {
            return Err(Error::LfeOutOfBand {
                frame,
                power: Power::new(power),
                out_of_band: Power::new(out_of_band),
            });
        }
        Ok(())
    }

    /// 输入结束：检查其余与输入有交集的分析窗。
    fn finish(&mut self, mdct: &LongFrameMdct) -> Result<()> {
        let length = i64::try_from(self.received).expect("采样数放得进 i64");
        while self.received > 0 && window_start(self.next_window) < length {
            self.check_next(mdct)?;
        }
        Ok(())
    }

    /// 第 `frame` 帧分析窗的全带功率和带外功率。窗外的采样按已收到的 `N` 个采样做端点镜像延拓。
    fn powers(&self, mdct: &LongFrameMdct, frame: u64) -> (f64, f64) {
        let start = window_start(frame);
        let mut block = [0.0; LONG_BLOCK_WINDOW];
        for (offset, slot) in block.iter_mut().enumerate() {
            let index = i64::try_from(offset)
                .ok()
                .and_then(|offset| start.checked_add(offset))
                .expect("窗内序号不溢出");
            *slot = self.mirrored(index);
        }
        let lines = mdct.forward(&block);
        let power: f64 = lines.iter().map(|line| line * line).sum::<f64>() / POWER_NORM;
        let out_of_band: f64 = lines
            .iter()
            .skip(lfe_lines())
            .map(|line| line * line)
            .sum::<f64>()
            / POWER_NORM;
        (power, out_of_band)
    }

    /// 周期为 `2N` 的端点镜像延拓：`x[-1 − j] = x[j]`，`x[N + j] = x[N − 1 − j]`。
    fn mirrored(&self, index: i64) -> f64 {
        let length = i64::try_from(self.received).expect("采样数放得进 i64");
        let period = length.checked_mul(2).expect("周期不溢出");
        let folded = index.rem_euclid(period);
        let position = if folded < length {
            folded
        } else {
            period
                .checked_sub(1)
                .and_then(|last| last.checked_sub(folded))
                .expect("折回后在输入内")
        };
        let kept = i64::try_from(self.recent.len()).expect("保留数放得进 i64");
        let offset = length
            .checked_sub(kept)
            .and_then(|first| position.checked_sub(first))
            .and_then(|offset| usize::try_from(offset).ok())
            .expect("延拓用到的采样仍在保留范围内");
        *self
            .recent
            .get(offset)
            .expect("延拓用到的采样仍在保留范围内")
    }
}

/// 第 `frame` 帧分析窗在输入中的起点 `(frame − 1) × 2048`。
fn window_start(frame: u64) -> i64 {
    i64::try_from(frame)
        .ok()
        .and_then(|frame| frame.checked_mul(2048))
        .and_then(|start| start.checked_add(M1_FIRST_WINDOW_START))
        .expect("帧号不溢出")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::asf::tests::{parse_five_one_frame, parse_frame};
    use crate::encoder::{M1Config, M1Encoder};

    const CONFIG: FiveOneConfig = FiveOneConfig {
        scale_factor: 160,
        frame_limit_bytes: 65_536,
    };

    /// 确定性的测试 PCM：正弦加伪随机噪声，幅度不超过 0.9。
    fn broadband(count: usize, seed: u64, frequency: f64) -> Vec<f32> {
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

    /// 与 `m1_signals` 相同的正弦：峰值比满幅低 `attenuation` dB，相位从 0 开始。
    fn sine(frequency: f64, attenuation: f64, count: usize) -> Vec<f32> {
        let amplitude = libm::pow(10.0, -attenuation / 20.0);
        (0..count)
            .map(|t| {
                let cycles = frequency * f64::from(u32::try_from(t).expect("不溢出")) / 48_000.0;
                (amplitude * libm::sin(core::f64::consts::TAU * (cycles - libm::floor(cycles))))
                    as f32
            })
            .collect()
    }

    /// 把六路 PCM 按 `chunk` 切分送入编码器。
    fn encode(
        inputs: &[Vec<f32>; FIVE_ONE_CHANNELS],
        chunk: usize,
    ) -> Result<(Vec<Vec<u8>>, FiveOneRecord)> {
        let mut encoder = FiveOneEncoder::new(CONFIG)?;
        let [first, ..] = inputs;
        let length = first.len();
        let mut frames = Vec::new();
        let mut offset = 0;
        while offset < length {
            let end = offset.saturating_add(chunk).min(length);
            let pieces = inputs
                .each_ref()
                .map(|input| input.get(offset..end).expect("片段范围"));
            frames.extend(encoder.push(&pieces)?);
            offset = end;
        }
        let (tail, record) = encoder.finish()?;
        frames.extend(tail);
        Ok((frames, record))
    }

    fn encode_m1(input: &[f32]) -> Vec<Vec<u8>> {
        let config = M1Config {
            scale_factor: CONFIG.scale_factor,
            frame_limit_bytes: CONFIG.frame_limit_bytes,
        };
        let mut encoder = M1Encoder::new_block_adaptive(config).expect("配置合法");
        let mut frames = encoder.push(input).expect("应能编码");
        frames.extend(encoder.finish().expect("应能结束").0);
        frames
    }

    const LENGTH: usize = 3 * 2048 + 777;

    fn test_inputs() -> [Vec<f32>; FIVE_ONE_CHANNELS] {
        [
            broadband(LENGTH, 1, 997.0),
            broadband(LENGTH, 2, 5000.0),
            broadband(LENGTH, 3, 220.0),
            sine(60.0, 10.0, LENGTH),
            broadband(LENGTH, 5, 12_000.0),
            broadband(LENGTH, 6, 40.0),
        ]
    }

    /// 五个全带声道（含非静音的中置）与同一 PCM 的 M1 编码逐帧读回相同的谱数据。读回器在测试中按语法表另写，
    /// 分别从 M1 的 `single_channel_element` 和 5.1 的 `5_X_channel_element` 中取出各声道的 `sf_info` 与 `sf_data`。
    #[test]
    fn full_band_channels_match_m1_bit_for_bit() {
        let inputs = test_inputs();
        let (frames, record) = encode(&inputs, 1000).expect("应能编码");
        assert_eq!(record.frames, 6);
        assert_eq!(record.delay, M1_DELAY);
        assert_eq!(record.first_window_start, -2048);
        assert_eq!(record.input_samples, 6921);
        let decoded: Vec<_> = frames
            .iter()
            .map(|frame| parse_five_one_frame(frame))
            .collect();
        for channel in [0, 1, 2, 4, 5] {
            let m1 = encode_m1(inputs.get(channel).expect("声道"));
            assert_eq!(m1.len(), frames.len());
            for (index, (m1_frame, five_one)) in m1.iter().zip(&decoded).enumerate() {
                let (_, expected) = parse_frame(m1_frame);
                assert_eq!(
                    five_one.get(channel),
                    Some(&expected),
                    "第 {index} 帧第 {channel} 路"
                );
            }
        }
    }

    #[test]
    fn lfe_keeps_only_the_first_seven_bands() {
        let (frames, _) = encode(&test_inputs(), 2048).expect("应能编码");
        let mut coded = 0;
        for frame in &frames {
            let [_, _, _, lfe, _, _] = parse_five_one_frame(frame);
            assert!(lfe.max_sfb <= usize::from(LFE_MAX_SFB));
            assert!(
                lfe.quantized
                    .iter()
                    .skip(lfe_lines())
                    .all(|&value| value == 0)
            );
            if lfe.quantized.iter().any(|&value| value != 0) {
                coded += 1;
            }
        }
        // 输入覆盖前 4 帧，第 5 帧还有重叠的尾部。
        assert!(coded >= 4, "{coded} 帧含 LFE 谱线");
    }

    #[test]
    fn output_does_not_depend_on_chunking() {
        let inputs = test_inputs();
        let (whole, _) = encode(&inputs, LENGTH).expect("应能编码");
        for chunk in [1, 480, 2048, 4097] {
            let (frames, _) = encode(&inputs, chunk).expect("应能编码");
            assert_eq!(frames, whole, "片段长度 {chunk}");
        }
    }

    /// 按编码器的调用顺序逐窗取出预检的两个功率。
    fn window_powers(samples: &[f32]) -> Vec<(f64, f64)> {
        let mdct = LongFrameMdct::new();
        let mut check = LfeBandCheck::default();
        let mut powers = Vec::new();
        for (index, &sample) in samples.iter().enumerate() {
            check.push(f64::from(sample));
            if index.wrapping_add(1).is_multiple_of(LONG_BLOCK_LINES) {
                powers.push(check.powers(&mdct, check.next_window));
                check.next_window = check.next_window.saturating_add(1);
            }
        }
        let length = i64::try_from(check.received).expect("不溢出");
        while window_start(check.next_window) < length {
            powers.push(check.powers(&mdct, check.next_window));
            check.next_window = check.next_window.saturating_add(1);
        }
        powers
    }

    fn ratios(powers: &[(f64, f64)]) -> (f64, f64) {
        let ratios: Vec<f64> = powers.iter().map(|(power, out)| out / power).collect();
        let max = ratios.iter().copied().fold(f64::MIN, f64::max);
        let min = ratios.iter().copied().fold(f64::MAX, f64::min);
        (min, max)
    }

    fn close(value: f64, reference: f64) -> bool {
        ((value - reference) / reference).abs() < 1e-5
    }

    /// 参考值由测试外的 numpy 程序按 ADR-0005 第 4 条另算：KBD 窗和 MDCT 按公式直接求和，不调用本仓库代码。
    #[test]
    fn precheck_powers_match_the_independent_reference() {
        let full = sine(100.0, 6.0, 98_304);
        let powers = window_powers(&full);
        assert_eq!(powers.len(), 49);
        let (_, max) = ratios(&powers);
        assert!(close(max, 1.006_034e-3), "100 Hz 最大占比 {max:e}");
        let [(power, out), ..] = powers.as_slice() else {
            panic!("至少一个窗");
        };
        assert!(close(*power, 1.255_330e-1) && close(*out, 1.262_904e-4));

        let powers = window_powers(full.get(..2049).expect("前 2049 个采样"));
        assert_eq!(powers.len(), 3);
        assert!(close(ratios(&powers).1, 1.039_967e-3));

        // 短于一帧的输入要反复延拓。
        let powers = window_powers(full.get(..100).expect("前 100 个采样"));
        assert_eq!(powers.len(), 2);
        assert!(close(ratios(&powers).1, 6.000_971e-3));

        let powers = window_powers(&sine(997.0, 6.0, 98_304));
        assert!(close(ratios(&powers).0, 9.966_215e-1));
    }

    fn with_lfe(lfe: Vec<f32>) -> [Vec<f32>; FIVE_ONE_CHANNELS] {
        let length = lfe.len();
        let mut inputs: [Vec<f32>; FIVE_ONE_CHANNELS] = core::array::from_fn(|_| vec![0.0; length]);
        let [_, _, _, slot, _, _] = &mut inputs;
        *slot = lfe;
        inputs
    }

    #[test]
    fn out_of_band_lfe_is_rejected_at_frame_zero() {
        let result = encode(&with_lfe(sine(997.0, 6.0, 98_304)), 4096);
        let Err(Error::LfeOutOfBand {
            frame,
            power,
            out_of_band,
        }) = result
        else {
            panic!("应拒绝 997 Hz 的 LFE：{result:?}");
        };
        assert_eq!(frame, 0);
        assert!(close(power.value(), 1.255_330e-1));
        assert!(close(out_of_band.value(), 1.251_089e-1));
    }

    #[test]
    fn absolute_floor_separates_quiet_inputs() {
        let scaled = |db: f64| -> Vec<f32> {
            let tone = sine(997.0, 6.0, 8192);
            let peak = tone
                .iter()
                .fold(0.0_f32, |peak, sample| peak.max(sample.abs()));
            let gain = libm::pow(10.0, db / 20.0) / f64::from(peak);
            tone.iter()
                .map(|&sample| (f64::from(sample) * gain) as f32)
                .collect()
        };
        assert!(matches!(
            encode(&with_lfe(scaled(-90.0)), 8192),
            Err(Error::LfeOutOfBand { frame: 0, .. })
        ));
        assert!(encode(&with_lfe(scaled(-110.0)), 8192).is_ok());
        assert!(encode(&with_lfe(vec![0.0; 8192]), 8192).is_ok());
        assert!(encode(&with_lfe(sine(100.0, 6.0, 98_304)), 4096).is_ok());
    }

    /// 带外突发只出现在 `[10240, 12288)`，与它重叠的第一个分析窗是第 5 帧的 `[8192, 12288)`。
    #[test]
    fn burst_is_rejected_at_the_first_overlapping_frame() {
        let mut lfe = vec![0.0; 16_384];
        let burst = sine(997.0, 6.0, 2048);
        lfe.get_mut(10_240..12_288)
            .expect("突发范围")
            .copy_from_slice(&burst);
        let inputs = with_lfe(lfe);
        let mut encoder = FiveOneEncoder::new(CONFIG).expect("配置合法");
        let mut written = 0;
        let mut rejected = None;
        for start in (0_usize..16_384).step_by(2048) {
            let pieces = inputs
                .each_ref()
                .map(|input| input.get(start..start.saturating_add(2048)).expect("片段"));
            match encoder.push(&pieces) {
                Ok(frames) => written = frames.len().saturating_add(written),
                Err(error) => {
                    rejected = Some(error);
                    break;
                }
            }
        }
        assert_eq!(written, 5);
        assert!(matches!(
            rejected,
            Some(Error::LfeOutOfBand { frame: 5, .. })
        ));
    }

    #[test]
    fn input_errors_are_reported() {
        let mut encoder = FiveOneEncoder::new(CONFIG).expect("配置合法");
        let ten = [0.0_f32; 10];
        let nine = [0.0_f32; 9];
        assert_eq!(
            encoder.push(&[&ten, &ten, &nine, &ten, &ten, &ten]),
            Err(Error::ChannelInputMismatch {
                channel: 2,
                samples: 9,
                expected: 10
            })
        );
        let mut encoder = FiveOneEncoder::new(CONFIG).expect("配置合法");
        encoder.push(&[&ten; FIVE_ONE_CHANNELS]).expect("应能送入");
        let mut bad = [0.0_f32; 10];
        *bad.get_mut(3).expect("序号") = f32::NAN;
        assert_eq!(
            encoder.push(&[&ten, &ten, &ten, &ten, &bad, &ten]),
            Err(Error::NonFiniteChannelSample {
                channel: 4,
                sample: 13
            })
        );
    }

    #[test]
    fn empty_input_writes_no_frames() {
        let encoder = FiveOneEncoder::new(CONFIG).expect("配置合法");
        let (frames, record) = encoder.finish().expect("应能结束");
        assert!(frames.is_empty());
        assert_eq!(record.frames, 0);
        assert_eq!(record.input_samples, 0);
    }
}
