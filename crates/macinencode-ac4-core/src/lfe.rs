//! 声道式 5.1 与 A-JOC 动态核心共用的 LFE 处理（ADR-0005 第 4 条、ADR-0010 第 2、4 条）。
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
use crate::encoder::MONO_FIRST_WINDOW_START;
use crate::error::{Error, Power, Result};
use crate::frame::{LFE_MAX_SFB, LongFrameSpectrum};
use crate::mdct::{LONG_BLOCK_WINDOW, LongFrameMdct};
use crate::tables::SFB_OFFSETS;

/// LFE 预检的相对容差，用于容纳分析窗泄漏（ADR-0005 第 4 条的工程选择）。
const LFE_RELATIVE_TOLERANCE: f64 = 0.01;

/// LFE 预检的绝对底限，用于近静音段（ADR-0005 第 4 条的工程选择）。
const LFE_POWER_FLOOR: f64 = 1e-10;

/// 预检保留的最近 LFE 采样数。末尾的镜像延拓最多回溯到 `N − 4095`，再留一个长块的余量。
const LFE_RECENT: usize = 2 * LONG_BLOCK_WINDOW;

/// 功率的归一化因子 `2M²`，`M = 2048`（ADR-0005 第 4 条）。
const POWER_NORM: f64 = 2.0 * 2048.0 * 2048.0;

/// LFE 可传输的谱线数：第 [`LFE_MAX_SFB`] 个比例因子带的上沿。
pub(crate) fn lfe_lines() -> usize {
    SFB_OFFSETS
        .get(usize::from(LFE_MAX_SFB))
        .map(|&offset| usize::from(offset))
        .expect("频带偏移表覆盖前 7 个频带")
}

/// 一个长块的 LFE 谱：变换后把 [`lfe_lines`] 起的谱线置零，再按块自适应比例因子量化，上限为 `ceiling`。
///
/// # Errors
///
/// 量化或 Huffman 编码出错时，见 [`LongFrameSpectrum::quantize`]。
pub(crate) fn lfe_spectrum(
    mdct: &LongFrameMdct,
    block: &[f64; LONG_BLOCK_WINDOW],
    ceiling: u8,
) -> Result<LongFrameSpectrum> {
    let mut lines = mdct.forward(block);
    for line in lines.iter_mut().skip(lfe_lines()) {
        *line = 0.0;
    }
    let scale_factor = block_scale_factor(&lines, ceiling);
    LongFrameSpectrum::quantize(&lines, scale_factor)
}

/// ADR-0005 第 4 条的 LFE 输入预检，按帧号顺序检查与输入有交集的分析窗。
#[derive(Debug, Default)]
pub(crate) struct LfeBandCheck {
    /// 最近收到的满幅为 1 的 LFE 采样，至多 [`LFE_RECENT`] 个。
    recent: VecDeque<f64>,
    /// 已收到的采样数。
    received: u64,
    /// 下一个待检分析窗的帧号。
    next_window: u64,
}

impl LfeBandCheck {
    pub(crate) fn push(&mut self, sample: f64) {
        if self.recent.len() == LFE_RECENT {
            self.recent.pop_front();
        }
        self.recent.push_back(sample);
        self.received = self.received.saturating_add(1);
    }

    /// 检查下一个分析窗。调用方保证该窗用到的采样都在保留范围内：帧边界时窗内输入齐全，
    /// 结束时延拓只回溯最后 4095 个采样。
    pub(crate) fn check_next(&mut self, mdct: &LongFrameMdct) -> Result<()> {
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
    pub(crate) fn finish(&mut self, mdct: &LongFrameMdct) -> Result<()> {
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
        .and_then(|start| start.checked_add(MONO_FIRST_WINDOW_START))
        .expect("帧号不溢出")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mdct::LONG_BLOCK_LINES;

    /// 与 `mono_signals` 相同的正弦：峰值比满幅低 `attenuation` dB，相位从 0 开始。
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
}
