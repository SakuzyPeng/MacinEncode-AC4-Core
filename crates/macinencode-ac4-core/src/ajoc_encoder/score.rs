//! 离线候选评分。按最终分配回放量化谱和矩阵，统一在输入样本坐标比较。
//! 不解析外部码流。估计只用于选择候选，实际对象输出由独立解码器验收。

mod wet;
use super::{ConstantRateFrame, CoreLines, FrameDry, SECOND_POINT_SLOT, Signal};
use crate::ajoc::{fine_dry_value, fine_wet_value};
use crate::asf::{quantize_lines, reconstruct_lines};
use crate::aspx::{ASPX_NOISE, AspxEnvelope};
use crate::error::Result;
use crate::frame::AjocBands;
use crate::mdct::{Complex, LONG_BLOCK_LINES, LongFrameMdct};
use crate::qmf::{QMF_SUBBANDS, QmfAnalysis, Synthesis, SynthesisHistory};
use wet::Decorrelator;

type Slot = [Complex; QMF_SUBBANDS];
const SLOTS: usize = LONG_BLOCK_LINES / QMF_SUBBANDS;
// 帧对齐 352 + 6 个历史时隙 + QMF 577。另一个长块的延迟由 Signal::previous 对齐。
const EXTRA: usize = 352 + 6 * QMF_SUBBANDS + 577;
const DELAY: usize = LONG_BLOCK_LINES + EXTRA;
const _: () = assert!(DELAY == 3361);

/// 每个有声对象按完整输入窗计算预测信噪比，单位 dB。完全静音的对象保留编号，不参与排名。
#[derive(Debug, Clone, PartialEq)]
pub struct QualityEstimate {
    pub object_snr_db: Vec<Option<f64>>,
    pub minimum_snr_db: Option<f64>,
    pub mean_snr_db: Option<f64>,
    /// 参与比较的节目采样数，不含预卷与排空。
    pub samples: u64,
}

#[derive(Debug)]
struct Object {
    carry: Box<[f64; EXTRA]>,
    history: SynthesisHistory,
    signal: f64,
    error: f64,
}

impl Object {
    fn new() -> Self {
        Self {
            carry: Box::new([0.0; EXTRA]),
            history: SynthesisHistory::new(),
            signal: 0.0,
            error: 0.0,
        }
    }

    fn update(
        &mut self,
        reference: &Signal,
        rendered: &[f64],
        range: std::ops::Range<usize>,
        active: impl Fn(usize) -> bool,
    ) {
        let (early, late) = reference.previous.split_at(LONG_BLOCK_LINES - EXTRA);
        for (offset, (x, y)) in self
            .carry
            .iter()
            .chain(early)
            .zip(rendered)
            .take(range.end)
            .skip(range.start)
            .enumerate()
        {
            // 增益为负无穷时，原始本体和还原本体都不参与渲染。数字零输入但增益非零时仍计误差。
            if !active(offset) {
                continue;
            }
            self.signal += x * x;
            let e = x - y;
            self.error += e * e;
        }
        self.carry.copy_from_slice(late);
    }

    fn snr(&self) -> Option<f64> {
        if self.signal == 0.0 {
            return None;
        }
        // 完全一致取有限上界，便于排序和序列化。信号丢失的误差等于信号功率，得 0 dB。
        Some(10.0 * libm::log10((self.signal / self.error).clamp(1e-30, 1e30)))
    }
}

fn scaled(z: Complex, gain: f64) -> Complex {
    Complex {
        re: z.re * gain,
        im: z.im * gain,
    }
}

#[derive(Debug)]
struct Column {
    overlap: Box<[f64; LONG_BLOCK_LINES]>,
    pcm: Signal,
    analysis: QmfAnalysis,
    subbands: Vec<Slot>,
    noise_index: usize,
}

impl Column {
    fn new() -> Self {
        Self {
            overlap: Box::new([0.0; LONG_BLOCK_LINES]),
            pcm: Signal::new(),
            analysis: QmfAnalysis::new(),
            subbands: Vec::with_capacity(SLOTS),
            noise_index: 0,
        }
    }

    fn synthesize(
        &mut self,
        mdct: &LongFrameMdct,
        original: &[f64; LONG_BLOCK_LINES],
        sf: u8,
    ) -> Result<()> {
        let indices = quantize_lines(original, sf)?;
        let time = mdct.inverse_windowed(&reconstruct_lines(&indices, sf));
        let (head, tail) = time.split_at(LONG_BLOCK_LINES);
        for ((out, &a), &b) in self
            .pcm
            .current
            .iter_mut()
            .zip(head)
            .zip(self.overlap.iter())
        {
            *out = a + b;
        }
        self.overlap.copy_from_slice(tail);
        self.subbands.clear();
        for samples in self.pcm.parameter_window().as_chunks::<QMF_SUBBANDS>().0 {
            self.subbands.push(self.analysis.slot(samples));
        }
        self.pcm.advance();
        Ok(())
    }

    /// 仅估计 A-SPX 的单包络配置。按实际复制源功率和量化噪声底估计 59–61，
    /// 忽略解码器的跨包络平滑与限幅差异。TS103190-1:v1.4.1:5.7.6.4。
    fn high(&mut self, envelope: AspxEnvelope, interpolate: bool) {
        let mut donor = [0.0; 3];
        for slot in &self.subbands {
            for (power, x) in donor.iter_mut().zip(slot.iter().skip(37)) {
                *power += x.re * x.re + x.im * x.im;
            }
        }
        if !interpolate {
            let mean = donor.iter().sum::<f64>() / 3.0;
            donor.fill(mean);
        }
        let total = 64.0 * libm::exp2(0.5 * f64::from(envelope.signal()));
        let ratio = libm::exp2(6.0 - f64::from(envelope.noise()));
        let direct = total / (1.0 + ratio);
        let noise = libm::sqrt(direct * ratio);
        // 伪代码 95 的 EPSILON = 1 与 ASF 时域幅度单位一致，弱复制源尤其敏感。
        let gains = donor.map(|x| libm::sqrt(direct / (1.0 + x / (SLOTS as f64))));
        for slot in &mut self.subbands {
            let (low, high) = slot.split_at_mut(59);
            high.fill(Complex::ZERO);
            for ((out, &src), gain) in high.iter_mut().zip(low.iter().skip(37)).zip(gains) {
                self.noise_index = self
                    .noise_index
                    .saturating_add(1)
                    .checked_rem(ASPX_NOISE.len())
                    .expect("表 D.2 非空");
                let &[re, im] = ASPX_NOISE.get(self.noise_index).expect("表 D.2");
                *out = scaled(src, gain).plus(scaled(Complex { re, im }, noise));
            }
        }
    }
}

/// 变换块 k 的控制系数与第 k+1 块完成重叠的信号配对（ADR-0008 第 6 条）。
#[derive(Debug)]
pub(super) struct Scorer<const N: usize> {
    columns: Vec<Column>,
    objects: Vec<Object>,
    synthesis: Synthesis,
    filters: Vec<Decorrelator>,
    bands: [u8; QMF_SUBBANDS],
    pending: Option<FrameDry<N>>,
    older: Option<FrameDry<N>>,
    envelopes: Option<[AspxEnvelope; N]>,
    frames: u64,
    samples: u64,
}

impl<const N: usize> Scorer<N> {
    pub(super) fn new(objects: usize, bands: AjocBands, decorrelators: u8) -> Self {
        Self {
            columns: (0..N).map(|_| Column::new()).collect(),
            objects: (0..objects).map(|_| Object::new()).collect(),
            synthesis: Synthesis::new(),
            filters: (0..usize::from(decorrelators))
                .map(Decorrelator::new)
                .collect(),
            bands: bands.subband_bands(),
            pending: None,
            older: None,
            envelopes: None,
            frames: 0,
            samples: 0,
        }
    }

    pub(super) fn score(
        &mut self,
        mdct: &LongFrameMdct,
        source: &[Signal],
        input_samples: u64,
        frame: TrialFrame<'_, N>,
    ) -> Result<()> {
        let scales = frame.core.scale_factors.iter().zip(frame.core.lines.iter());
        let offsets = frame.rate.map_or([0; N], |r| {
            r.refined_channels
                .map(|f| r.scale_factor_offset.saturating_sub(u8::from(f)))
        });
        for (q, ((column, (base, lines)), offset)) in
            self.columns.iter_mut().zip(scales).zip(offsets).enumerate()
        {
            column.synthesize(mdct, lines, base.saturating_add(offset))?;
            if let Some(envelopes) = &self.envelopes {
                column.high(*envelopes.get(q).expect("核心列"), N == 5);
            }
        }
        // 合成和统计都只保留帧长级的历史，不保存整片重建 PCM。
        let mut estimated = vec![Vec::with_capacity(LONG_BLOCK_LINES); self.objects.len()];
        let mut subbands = vec![[Complex::ZERO; QMF_SUBBANDS]; self.objects.len()];
        let mut inputs = vec![[Complex::ZERO; QMF_SUBBANDS]; self.filters.len()];
        for slot in 0..SLOTS {
            // 一步斜坡按 ICLForge 的下一时隙生效约定计分（ADR-0014）。
            let control = if slot == 0 {
                self.older
                    .as_ref()
                    .map(|f| (f, f.points.len().saturating_sub(1)))
            } else {
                self.pending.as_ref().map(|f| {
                    (
                        f,
                        usize::from(f.points.len() > 1 && slot > usize::from(SECOND_POINT_SLOT)),
                    )
                })
            };
            subbands.fill([Complex::ZERO; QMF_SUBBANDS]);
            inputs.fill([Complex::ZERO; QMF_SUBBANDS]);
            if let Some((parameters, point)) = control {
                let dry = parameters.points.get(point).expect("当前点");
                for (out, row) in subbands.iter_mut().zip(dry) {
                    for (column, indices) in self.columns.iter().zip(row) {
                        for ((z, &x), &b) in out
                            .iter_mut()
                            .zip(column.subbands.get(slot).expect("时隙"))
                            .zip(&self.bands)
                        {
                            let code = *indices.get(usize::from(b)).expect("参数带");
                            let c = fine_dry_value(code).expect("量化后 dry");
                            *z = z.plus(scaled(x, c));
                        }
                    }
                }
                if let Some(wet) = parameters.wet.get(point) {
                    // TS103190-2:v1.3.1:5.7.3.6，去相关输入为 |W|ᵀ C x。
                    for (out, weights) in subbands.iter().zip(wet) {
                        for (input, indices) in inputs.iter_mut().zip(weights) {
                            for ((u, &z), &b) in input.iter_mut().zip(out).zip(&self.bands) {
                                let w =
                                    fine_wet_value(*indices.get(usize::from(b)).expect("参数带"))
                                        .expect("wet");
                                *u = u.plus(scaled(z, w.abs()));
                            }
                        }
                    }
                    for (index, (filter, input)) in self.filters.iter_mut().zip(&inputs).enumerate()
                    {
                        let output = filter.slot(input);
                        for (out, weights) in subbands.iter_mut().zip(wet) {
                            let indices = weights.get(index).expect("去相关器");
                            for ((z, &y), &b) in out.iter_mut().zip(&output).zip(&self.bands) {
                                let w =
                                    fine_wet_value(*indices.get(usize::from(b)).expect("参数带"))
                                        .expect("wet");
                                *z = z.plus(scaled(y, w));
                            }
                        }
                    }
                }
            }
            for ((object, pcm), q) in self.objects.iter_mut().zip(&mut estimated).zip(&subbands) {
                pcm.extend(self.synthesis.slot(&mut object.history, q));
            }
        }
        let at = self.frames.saturating_mul(LONG_BLOCK_LINES as u64);
        let until = |sample: u64| {
            usize::try_from(sample.saturating_add(DELAY as u64).saturating_sub(at))
                .unwrap_or(usize::MAX)
                .min(LONG_BLOCK_LINES)
        };
        let range = until(0)..until(input_samples);
        let first = i64::try_from(self.samples).expect("输入时间坐标");
        let last =
            first.saturating_add(i64::try_from(range.len().saturating_sub(1)).expect("帧内采样"));
        let properties = frame.schedule.window_properties(first, last);
        for (id, (((object, reference), output), (_, gain))) in self
            .objects
            .iter_mut()
            .zip(source)
            .zip(&estimated)
            .zip(properties)
            .enumerate()
        {
            object.update(reference, output, range.clone(), |offset| {
                if let Some(value) = gain {
                    return value != crate::ObjectGain::SILENT;
                }
                let at = first.saturating_add(i64::try_from(offset).expect("帧内采样"));
                frame
                    .schedule
                    .trajectory(id, at)
                    .is_some_and(|(g, _)| g != 0.0)
            });
        }
        self.older = self.pending.replace(frame.dry.clone());
        self.envelopes = frame.envelopes;
        self.frames = self.frames.saturating_add(1);
        self.samples = self.samples.saturating_add(range.len() as u64);
        Ok(())
    }

    pub(super) fn result(&self) -> QualityEstimate {
        let scores: Vec<_> = self.objects.iter().map(Object::snr).collect();
        let mut count = 0_u32;
        let mut minimum = f64::INFINITY;
        let mut sum = 0.0;
        for &score in scores.iter().flatten() {
            count = count.saturating_add(1);
            sum += score;
            minimum = minimum.min(score);
        }
        QualityEstimate {
            minimum_snr_db: (count > 0).then_some(minimum),
            mean_snr_db: (count > 0).then(|| sum / f64::from(count)),
            object_snr_db: scores,
            samples: self.samples,
        }
    }
}

pub(super) struct TrialFrame<'a, const N: usize> {
    pub core: &'a CoreLines<'a>,
    pub schedule: &'a crate::ObjectSchedule,
    pub dry: &'a FrameDry<N>,
    pub envelopes: Option<[AspxEnvelope; N]>,
    pub rate: Option<&'a ConstantRateFrame<N>>,
}
