//! M4-2 的 A-SPX 包络估计（ADR-0009 第 3 条）。参数估计属于工程选择，规范只规定解码端如何使用这些值。
//!
//! 各路下混沿用 dry 参数窗。分别测量每对复制源与目标子带在 32 个 QMF 时隙的能量，
//! 以各目标子带超过其复制源的部分估计需补的噪声。包络与噪声功率比按 `scf = 64 · 2^(q / 2)`、
//! `Q = 2^(6 − q_noise)` 量化（`TS103190-1:v1.4.1:5.7.6.3.5` 伪代码 82、83）。
//!
//! `TS103190-1:v1.4.1:5.7.6.4.2.1` 将 `est_sig` 定义为时频区域内 `Q_high` 的平均模平方。
//! 本配置中，伪代码 95 对同一子带、同一包络的所有时隙施加相同增益（`TS103190-1:v1.4.1:5.7.6.4.2.2`）。
//! 复制源充足时，复制分量在该包络内的平均功率约为 `scf / (1 + Q)`，各时隙保留源信号的幅度起伏。
//! 因此取目标带的平均能量为 `scf`。伪代码 90 按 A-SPX 时隙数归一化，比正文少除 `num_ts_in_ats`。
//! 按该分母计算，本配置的 `est_sig` 加倍，同一 `scf` 下复制分量的平均功率低约 3 dB。
//! ADR-0009 的 ICLForge 实解支持正文的标度。合成噪声取待补能量的 2 倍，系数来自 PCM 电平标定。

use crate::aspx::{AspxEnvelope, MAX_ASPX_NOISE_INDEX, MAX_ASPX_SIGNAL_INDEX};
use crate::dry_matrix::PARAMETER_WINDOW;
use crate::frame::AJOC_CORE_CHANNELS;
use crate::mdct::Complex;
use crate::qmf::{QMF_SUBBANDS, QmfAnalysis};

/// 交叉子带 `sbx`，即 A-SPX 频段的首个 QMF 子带：主表取高分辨率模板第 14–22 项（子带 40–62），
/// 交叉子带偏移 7 落在子带 59（伪代码 67、68，见 [`crate::aspx`] 的配置）。
const CROSSOVER_SUBBAND: usize = 59;
/// A-SPX 频段的上界 `sbz`：主表的最后一个边界 62（伪代码 67）。
const STOP_SUBBAND: usize = 62;
/// 本配置只有一个宽 3 子带的 patch，源子带 37–39 依次复制到 59–61
/// （`TS103190-1:v1.4.1:5.7.6.3.1.4` 伪代码 71）。
const SOURCE_SUBBAND: usize = 37;
const PATCH_WIDTH: usize = STOP_SUBBAND - CROSSOVER_SUBBAND;
const ENVELOPE_SAMPLES: usize = (PARAMETER_WINDOW / QMF_SUBBANDS) * PATCH_WIDTH;
const MIN_SIGNAL_ENERGY: f64 = 64.0;

/// 核心 ASF 只编码这条零基 MDCT 谱线以下的成分：2048 条谱线对应 64 个 QMF 子带，每个子带 32 条，
/// 交叉子带 59 从谱线 1888 开始（ADR-0009 第 3 条）。
pub(crate) const CROSSOVER_LINE: usize = 1888;

const _: () = assert!(CROSSOVER_LINE == CROSSOVER_SUBBAND * (2048 / QMF_SUBBANDS));

#[derive(Debug, Clone, Copy, Default)]
struct BandPower {
    source: f64,
    target: f64,
}

fn power(value: Complex) -> f64 {
    value.re * value.re + value.im * value.im
}

/// 动态核心的包络估计器。每路的 QMF 状态跨帧保留，由零状态开始，与 dry 估计一致。
#[derive(Debug, Clone)]
pub(crate) struct AspxEnvelopeEstimator<const N: usize = AJOC_CORE_CHANNELS> {
    analyses: Vec<QmfAnalysis>,
}

impl<const N: usize> AspxEnvelopeEstimator<N> {
    pub(crate) fn new() -> Self {
        Self {
            analyses: vec![QmfAnalysis::new(); N],
        }
    }

    /// 送入一帧参数窗，`core` 按矩阵列序给出下混，单位为 ASF 时域幅度。返回各路的量化值。
    pub(crate) fn frame(&mut self, core: &[Box<[f64; PARAMETER_WINDOW]>; N]) -> [AspxEnvelope; N] {
        let mut channels = [[BandPower::default(); PATCH_WIDTH]; N];
        for ((analysis, window), bands) in self.analyses.iter_mut().zip(core).zip(&mut channels) {
            let (slots, _) = window.as_chunks::<QMF_SUBBANDS>();
            for slot in slots {
                let subbands = analysis.slot(slot);
                let source = subbands
                    .get(SOURCE_SUBBAND..SOURCE_SUBBAND + PATCH_WIDTH)
                    .expect("固定复制源");
                let target = subbands
                    .get(CROSSOVER_SUBBAND..STOP_SUBBAND)
                    .expect("固定目标带");
                for ((band, &low), &high) in bands.iter_mut().zip(source).zip(target) {
                    band.source += power(low);
                    band.target += power(high);
                }
            }
        }
        channels.map(|bands| {
            let target = bands.iter().map(|b| b.target).sum::<f64>() / ENVELOPE_SAMPLES as f64;
            let missing = bands
                .iter()
                .map(|b| (b.target - b.source).max(0.0))
                .sum::<f64>()
                / ENVELOPE_SAMPLES as f64;
            quantize_envelope(target, missing)
        })
    }
}

/// 每个 QMF 样本的平均能量对应的信号包络索引。
fn signal_index(mean_energy: f64) -> u8 {
    if mean_energy.is_nan() || mean_energy <= 0.0 {
        return 0;
    }
    let index = libm::round(2.0 * libm::log2(mean_energy / MIN_SIGNAL_ENERGY));
    index.clamp(0.0, f64::from(MAX_ASPX_SIGNAL_INDEX)) as u8
}

fn quantize_envelope(target: f64, missing: f64) -> AspxEnvelope {
    // 独立复噪声合成为实 PCM 时，实测同一包络的带内功率约为复制信号的一半。
    let noise = 2.0 * missing;
    let signal = (target - missing) + noise;
    // 信号索引最低表示 64。低于这一档时仍按输入能量分配噪声，避免将微弱泄漏放大为整档噪声。
    let remaining = signal.max(MIN_SIGNAL_ENERGY) - noise;
    let noise_index = if noise == 0.0 {
        MAX_ASPX_NOISE_INDEX
    } else if remaining <= 0.0 {
        0
    } else {
        let index = libm::round(6.0 - libm::log2(noise / remaining));
        index.clamp(0.0, f64::from(MAX_ASPX_NOISE_INDEX)) as u8
    };
    AspxEnvelope::new(signal_index(signal), noise_index).expect("两项量化索引均已限在码本内")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 每个 QMF 样本的反量化能量为 `64 · 2^(q/2)`。两档带限噪声另以独立 QMF 的绝对能量核对。
    #[test]
    fn indices_follow_the_dequantization_step() {
        let energy = |q: f64| 64.0 * libm::pow(2.0, q / 2.0);
        assert_eq!(signal_index(582_240_678.0), 46);
        assert_eq!(signal_index(2_328_961_888.0), 50);
        for q in [0_u8, 1, 32, 69, 70] {
            assert_eq!(signal_index(energy(f64::from(q))), q);
        }
        assert_eq!(signal_index(energy(31.5)), 32);
        assert_eq!(signal_index(energy(31.49)), 31);
        assert_eq!(signal_index(0.0), 0);
        assert_eq!(signal_index(f64::NAN), 0);
        assert_eq!(signal_index(energy(-10.0)), 0);
        assert_eq!(signal_index(energy(90.0)), 70);
    }

    #[test]
    fn noise_uses_the_residual_after_copying() {
        let energy = 582_240_678.0;
        let copy = quantize_envelope(energy, 0.0);
        assert_eq!((copy.signal(), copy.noise()), (46, 29));
        let noise = quantize_envelope(energy, energy);
        assert_eq!((noise.signal(), noise.noise()), (48, 0));
        assert_eq!(quantize_envelope(192.0, 64.0).noise(), 6);
        assert_eq!(quantize_envelope(320.0, 64.0).noise(), 7);
        assert_eq!(quantize_envelope(320.0, 256.0).noise(), 3);
        assert_eq!(quantize_envelope(1.0, 1.0).noise(), 11);
        assert_eq!(quantize_envelope(0.0, 0.0).noise(), MAX_ASPX_NOISE_INDEX);
    }

    fn tone(frequency: f64, amplitude: f64, frames: usize) -> Vec<Box<[f64; PARAMETER_WINDOW]>> {
        (0..frames)
            .map(|frame| {
                Box::new(core::array::from_fn(|n| {
                    let t =
                        frame.saturating_mul(PARAMETER_WINDOW).saturating_add(n) as f64 / 48_000.0;
                    amplitude * libm::sin(core::f64::consts::TAU * frequency * t)
                }))
            })
            .collect()
    }

    /// 稳态正弦放在子带 60 中心（22 687.5 Hz）时，振幅加倍使能量升 6.02 dB，索引恰好升 4 级；
    /// 交叉频率以下的正弦不进入 A-SPX 频段。第 0 帧含 QMF 的启动瞬态，从第 2 帧起比较。
    #[test]
    fn steady_tones_scale_by_the_quantization_step() {
        let index_of = |frequency: f64, amplitude: f64| {
            let mut estimator = AspxEnvelopeEstimator::<AJOC_CORE_CHANNELS>::new();
            let windows = tone(frequency, amplitude, 3);
            let mut last = None;
            for window in &windows {
                let core = core::array::from_fn(|_| window.clone());
                last = Some(estimator.frame(&core));
            }
            let [left, ..] = last.expect("三帧");
            left
        };
        let centre = 60.5 * 375.0;
        let quiet = index_of(centre, 1000.0);
        let loud = index_of(centre, 2000.0);
        assert_eq!(quiet.noise(), 0);
        assert!(quiet.signal() > 0, "{quiet:?}");
        assert_eq!(loud.signal(), quiet.signal() + 4);
        assert_eq!(index_of(10_000.0, 2000.0).signal(), 0);
    }

    #[test]
    fn a_source_in_another_subband_cannot_supply_the_target() {
        let target = tone(60.5 * 375.0, 1000.0, 3);
        let matched = tone(38.5 * 375.0, 2000.0, 3);
        let other = tone(37.5 * 375.0, 2000.0, 3);
        let mut estimator = AspxEnvelopeEstimator::<AJOC_CORE_CHANNELS>::new();
        let mut last = None;
        for ((high, source), wrong_source) in target.iter().zip(&matched).zip(&other) {
            let core = core::array::from_fn(|ch| {
                let mut window = high.clone();
                let donor = if ch == 0 { source } else { wrong_source };
                for (sample, low) in window.iter_mut().zip(donor.iter()) {
                    *sample += low;
                }
                window
            });
            last = Some(estimator.frame(&core));
        }
        let [supported, missing, ..] = last.expect("三帧");
        assert!(supported.noise() >= 15, "{supported:?}");
        assert_eq!(missing.noise(), 0);
        assert_eq!(missing.signal(), supported.signal() + 2);
    }
}
