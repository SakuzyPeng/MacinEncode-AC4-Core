//! 由输入和量化谱线预测两种验收输出。滤波和裁剪的位置见 ADR-0003 的噪声脉冲直通对照。

use super::N;
use crate::mdct::{Complex, Fft};
use crate::tables::QWIN;
use core::f64::consts::{PI, TAU};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Bandwidth {
    Full,
    Limited,
}

pub(super) const PATHS: [Bandwidth; 2] = [Bandwidth::Full, Bandwidth::Limited];
const BANDS: usize = 31;
type Powers = [f64; BANDS];

#[derive(Debug)]
pub(super) struct Model {
    /// 伪代码 65、66 的复数调制合并后仅与两个时标之和有关。
    limited_kernel: Vec<f64>,
    fft: Fft<N>,
    hann: Vec<f64>,
    bins: Vec<Option<usize>>,
    passband_count: usize,
}

impl Model {
    pub(super) fn new() -> Self {
        let limited_kernel = (-128..=126)
            .map(|m| {
                (0..48)
                    .map(|s| libm::cos(PI / 64.0 * f64::from(m) * (f64::from(s) + 0.5)))
                    .sum::<f64>()
                    / 64.0
            })
            .collect();
        // IEC 61260-1 十进制 1/3 倍频程，与 mono_compare 的周期 Hann 窗和频点归属一致。
        let edges: Vec<_> = (-35..=27)
            .step_by(2)
            .map(|e| 1000.0 * libm::pow(10.0, f64::from(e) / 20.0))
            .collect();
        let bins = (0..=N / 2)
            .map(|k| {
                let hz = k as f64 * 48_000.0 / N as f64;
                edges
                    .windows(2)
                    .position(|pair| matches!(pair, [lo, hi] if *lo <= hz && hz < *hi))
            })
            .collect();
        Self {
            limited_kernel,
            fft: Fft::new(),
            hann: (0..N)
                .map(|n| 0.5 - 0.5 * libm::cos(TAU * n as f64 / N as f64))
                .collect(),
            bins,
            passband_count: edges
                .iter()
                .skip(1)
                .take_while(|&&hi| hi <= 18_000.0)
                .count(),
        }
    }

    /// 输入是一或两个完整跳步，在输入时间坐标上输出左右各多一个跳步，包含整个滤波响应。
    /// 空向量表示全零贡献。对每个块分别滤波，在相加后才做 PCM16 舍入。
    pub(super) fn filter(&self, pcm: &[f64], bandwidth: Bandwidth) -> Vec<f64> {
        if pcm.iter().all(|&v| v == 0.0) {
            return Vec::new();
        }
        // 撤去整数个时隙的延迟不改变 QMF 相位。DRP 在分析前补 352 = 5×64 + 32 个采样。
        let phase = if bandwidth == Bandwidth::Limited {
            32
        } else {
            0
        };
        let mut padded = vec![0.0; 576_usize.saturating_add(phase)];
        padded.extend_from_slice(pcm);
        padded.resize(padded.len().saturating_add(640), 0.0);
        let mut output = vec![0.0; pcm.len().saturating_add(2 * N)];
        let origin = (N - 577).saturating_sub(phase);
        for (slot, history) in padded.windows(640).step_by(64).enumerate() {
            // TS103190-1:v1.4.1:5.7.3.2，伪代码 65。最新输入在延迟线首部。
            let mut u = [0.0; 128];
            for (samples, weights) in history
                .as_chunks::<128>()
                .0
                .iter()
                .rev()
                .zip(QWIN.as_chunks::<128>().0)
            {
                for ((sum, sample), w) in u.iter_mut().zip(samples.iter().rev()).zip(weights) {
                    *sum += sample * w;
                }
            }
            if u.iter().all(|&v| v == 0.0) {
                continue;
            }
            // TS103190-1:v1.4.1:5.7.4.2，伪代码 66。64 带的余弦和化为一次反序排列；
            // 48 带保留 K[m] = Σ_s cos(π m (s+1/2)/64) / 64，其中 m = j+n−128。
            let mut v = [0.0; 128];
            match bandwidth {
                Bandwidth::Full => {
                    v[0] = -u[0];
                    for (dst, src) in v.iter_mut().skip(1).zip(u.iter().skip(1).rev()) {
                        *dst = *src;
                    }
                }
                Bandwidth::Limited => {
                    for (dst, kernel) in v.iter_mut().zip(self.limited_kernel.windows(128)) {
                        *dst = u.iter().zip(kernel).map(|(a, b)| a * b).sum();
                    }
                }
            }
            let start = origin.saturating_add(slot.saturating_mul(64));
            let (even, odd) = v.split_at(64);
            for ((dst, w), section) in output
                .get_mut(start..)
                .expect("滤波响应在左右补齐范围内")
                .as_chunks_mut::<64>()
                .0
                .iter_mut()
                .zip(QWIN.as_chunks::<64>().0)
                .zip([even, odd].into_iter().cycle())
            {
                for ((sample, weight), value) in dst.iter_mut().zip(w).zip(section) {
                    *sample += weight * value;
                }
            }
        }
        output
    }

    fn powers(&self, pcm: &[f64], pcm16: bool) -> Powers {
        let mut input = vec![Complex { re: 0.0, im: 0.0 }; N];
        for ((z, &x), w) in input.iter_mut().zip(pcm).zip(&self.hann) {
            let x = if pcm16 {
                x.round_ties_even().clamp(-32768.0, 32767.0)
            } else {
                x
            };
            z.re = x * w;
        }
        let mut power = [0.0; BANDS];
        for (z, id) in self.fft.transform(input).iter().zip(&self.bins) {
            if let Some(band) = id.and_then(|i| power.get_mut(i)) {
                *band += z.re * z.re + z.im * z.im;
            }
        }
        power
    }

    pub(super) fn reference(&self, pcm: &[f64], limited: &[f64]) -> Reference {
        let power = self.powers(pcm, false);
        let floor = power.iter().sum::<f64>() * 0.001;
        let mut reference = Reference {
            power,
            floor,
            bounds: [(-21.0, 6.0); 2],
            len: pcm.len(),
        };
        for ((bounds, path), control) in reference.bounds.iter_mut().zip(PATHS).zip([pcm, limited])
        {
            let (lo, hi) = self.range(&power, floor, control, path);
            *bounds = (lo.floor().min(-21.0), hi.ceil().max(6.0));
        }
        reference
    }

    fn range(&self, reference: &Powers, floor: f64, output: &[f64], path: Bandwidth) -> (f64, f64) {
        let count = if path == Bandwidth::Full {
            BANDS
        } else {
            self.passband_count
        };
        let powers = self.powers(output, true);
        reference
            .iter()
            .zip(powers)
            .take(count)
            .filter(|(r, _)| **r > 0.0 && **r >= floor)
            .map(|(r, y)| (1000.0 * libm::log10(y / r)).round_ties_even() / 100.0)
            .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), db| {
                (lo.min(db), hi.max(db))
            })
    }

    /// 超限量以百分之一 dB 的整数参与排序，与报告精度相同。
    pub(super) fn excess(&self, r: &Reference, output: &[f64], path: Bandwidth) -> u32 {
        let (lo, hi) = self.range(&r.power, r.floor, output, path);
        let (lower, upper) = match path {
            Bandwidth::Full => r.bounds[0],
            Bandwidth::Limited => r.bounds[1],
        };
        // 参考非零而重建能量为零时，赋有限的搜索代价，仍计为一个超限项。
        let below = if lo >= lower {
            0.0
        } else if lo.is_infinite() {
            1000.0
        } else {
            lower - lo
        };
        ((hi - upper).max(below) * 100.0).round() as u32
    }
}

#[derive(Debug)]
pub(super) struct Reference {
    power: Powers,
    floor: f64,
    bounds: [(f64, f64); 2],
    pub(super) len: usize,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encoder::tests::qmf_round_trip;

    #[test]
    fn aligned_contributions_match_explicit_qmf_analysis_and_synthesis() {
        let mut input = [0.0; N];
        for (i, v) in [(0, 1.0), (63, -0.75), (705, 0.125), (N - 1, 0.5)] {
            *input.get_mut(i).unwrap() = v;
        }
        let model = Model::new();
        for (path, bands, phase) in [
            (Bandwidth::Full, 64, 0_usize),
            (Bandwidth::Limited, 48, 352),
        ] {
            let projection = model.filter(&input, path);
            let start = phase.saturating_add(577);
            let length = projection.len().saturating_add(start).next_multiple_of(64);
            let mut padded = vec![0.0; length];
            let position = N.saturating_add(phase);
            padded
                .get_mut(position..position.saturating_add(N))
                .unwrap()
                .copy_from_slice(&input);
            let direct = qmf_round_trip(&padded, 0, bands);
            let error = projection
                .iter()
                .zip(direct.iter().skip(start))
                .map(|(a, b)| (a - b).abs())
                .fold(0.0, f64::max);
            assert_eq!(projection.len(), 3 * N);
            assert!(error < 1e-12, "{path:?} maximum sample error {error}");
        }
    }
}
