//! M4-2 的 A-SPX 包络估计（ADR-0009 第 3 条）。参数估计属于工程选择，规范只规定解码端如何使用这些值。
//!
//! 每帧对五路核心下混的参数窗连续做 QMF 分析，窗口与 dry 估计相同。取 A-SPX 频段子带 59–61 在 32 个 QMF 时隙上
//! 每个复数样本的平均能量 `E = mean |Q|²`。
//!
//! 解码端取 `aspx_interpolation = 1` 时，按每个 A-SPX 时隙对 HF 生成信号估计能量（伪代码 90）。增益后每个
//! QMF 样本的能量为 `scf / (num_ts_in_ats · (1 + Q))`，另加能量为 `scf · Q / (1 + Q)` 的噪声
//! （伪代码 94、95、102、106、107）。其中 `scf = 64 · 2^(q / 2)`（伪代码 82），`Q = 2^(6 − q_noise)`（伪代码 83）。
//! 噪声底固定为最低档 29 时 `Q = 2^−23`，所以包络取 `scf = num_ts_in_ats · E`，在对数域四舍五入到最近的 1.5 dB 级，
//! 并限在码本的 0–70 内。
//!
//! 噪声底的取值与 ADR-0009 复测的时序对照相同。最小子集只有 22.1–23.25 kHz 一组，只要求带内能量；
//! 低带复制源为零时，这一档不会补出高频。

use crate::aspx::{AspxEnvelope, MAX_ASPX_SIGNAL_INDEX};
use crate::dry_matrix::PARAMETER_WINDOW;
use crate::frame::AJOC_CORE_CHANNELS;
use crate::qmf::{QMF_SUBBANDS, QmfAnalysis};

/// 交叉子带 `sbx`，即 A-SPX 频段的首个 QMF 子带：主表取高分辨率模板第 14–22 项（子带 40–62），
/// 交叉子带偏移 7 落在子带 59（伪代码 67、68，见 [`crate::aspx`] 的配置）。
const CROSSOVER_SUBBAND: usize = 59;
/// A-SPX 频段的上界 `sbz`：主表的最后一个边界 62（伪代码 67）。
const STOP_SUBBAND: usize = 62;
/// 每个 A-SPX 时隙的 QMF 时隙数 `num_ts_in_ats`：2048 采样的帧取 2（表 192）。
const QMF_SLOTS_PER_ASPX_SLOT: u32 = 2;

/// 固定的噪声底索引：`Q = 2^(6 − 29)`。
pub(crate) const NOISE_FLOOR_INDEX: u8 = 29;

/// 核心 ASF 只编码这条零基 MDCT 谱线以下的成分：2048 条谱线对应 64 个 QMF 子带，每个子带 32 条，
/// 交叉子带 59 从谱线 1888 开始（ADR-0009 第 3 条）。
pub(crate) const CROSSOVER_LINE: usize = 1888;

const _: () = assert!(CROSSOVER_LINE == CROSSOVER_SUBBAND * (2048 / QMF_SUBBANDS));

/// 五路核心的包络估计器。每路的 QMF 状态跨帧保留，由零状态开始，与 dry 估计一致。
#[derive(Debug, Clone)]
pub(crate) struct AspxEnvelopeEstimator {
    analyses: Vec<QmfAnalysis>,
}

impl AspxEnvelopeEstimator {
    pub(crate) fn new() -> Self {
        Self {
            analyses: vec![QmfAnalysis::new(); AJOC_CORE_CHANNELS],
        }
    }

    /// 送入一帧参数窗，`core` 依次为 L、R、C、后左、后右的下混，单位为 ASF 时域幅度。返回各路的量化值。
    pub(crate) fn frame(
        &mut self,
        core: &[Box<[f64; PARAMETER_WINDOW]>; AJOC_CORE_CHANNELS],
    ) -> [AspxEnvelope; AJOC_CORE_CHANNELS] {
        let mut energies = [0.0; AJOC_CORE_CHANNELS];
        let mut samples = 0_u32;
        for (analysis, (window, energy)) in
            self.analyses.iter_mut().zip(core.iter().zip(&mut energies))
        {
            let (slots, _) = window.as_chunks::<QMF_SUBBANDS>();
            samples = 0;
            for slot in slots {
                let subbands = analysis.slot(slot);
                for value in subbands.get(CROSSOVER_SUBBAND..STOP_SUBBAND).unwrap_or(&[]) {
                    *energy += value.re * value.re + value.im * value.im;
                    samples = samples.saturating_add(1);
                }
            }
        }
        energies.map(|energy| {
            let mean = if samples == 0 {
                0.0
            } else {
                energy / f64::from(samples)
            };
            AspxEnvelope::new(signal_index(mean), NOISE_FLOOR_INDEX)
                .expect("信号索引已限在码本内，噪声底为常量")
        })
    }
}

/// 每个 QMF 样本的平均能量对应的信号包络索引。
pub(crate) fn signal_index(mean_energy: f64) -> u8 {
    if mean_energy.is_nan() || mean_energy <= 0.0 {
        return 0;
    }
    let scf = mean_energy * f64::from(QMF_SLOTS_PER_ASPX_SLOT);
    let index = libm::round(2.0 * libm::log2(scf / 64.0));
    if index <= 0.0 {
        0
    } else if index >= f64::from(MAX_ASPX_SIGNAL_INDEX) {
        MAX_ASPX_SIGNAL_INDEX
    } else {
        // 已限在 1–69 内，转换精确。
        index as u8
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 由解码端的反量化式反推：`E = 64 · 2^(q/2) / 2` 时恰好得到 q，相邻级的几何中点四舍五入到较高一级。
    #[test]
    fn indices_follow_the_dequantization_step() {
        let energy = |q: f64| 64.0 * libm::pow(2.0, q / 2.0) / 2.0;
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
            let mut estimator = AspxEnvelopeEstimator::new();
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
        assert_eq!(quiet.noise(), NOISE_FLOOR_INDEX);
        assert!(quiet.signal() > 0, "{quiet:?}");
        assert_eq!(loud.signal(), quiet.signal() + 4);
        assert_eq!(index_of(10_000.0, 2000.0).signal(), 0);
    }
}
