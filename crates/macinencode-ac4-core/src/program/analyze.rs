//! 均衡模式的空间与同带冲突预分析。只用来排列试编顺序，实际帧预算和分离质量另验。
use super::{AjocPcmSource, Fingerprint, SelectionError, visit};
use crate::ajoc_encoder::written_bands_for;
use crate::downmix::{pan, targets};
use crate::frame::{AJOC_PARAMETER_BANDS, AjocBands, AjocCoreLayout, MAX_DYNAMIC_AJOC_OBJECTS};
use crate::mdct::LONG_BLOCK_LINES;
use crate::qmf::{QMF_SUBBANDS, QmfAnalysis};
use crate::scene::{ObjectMetadata, ObjectSchedule};
use crate::{AjocConfig, Error, RateControl};

pub(super) const LAYOUTS: [AjocCoreLayout; 4] = [
    AjocCoreLayout::Five,
    AjocCoreLayout::Seven,
    AjocCoreLayout::Nine,
    AjocCoreLayout::Eleven,
];

/// 布局的整片预分析结果。各量均为相对代价，较低的先尝试。最终的音质另见 TrialSummary。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LayoutEstimate {
    pub layout: AjocCoreLayout,
    /// 每带每列中，除最强对象以外的功率份额。
    pub overlap: f64,
    /// 位置投影的功率加权平方误差。
    pub position_error: f64,
    /// 比五路多写的列的估计开销与平均帧预算之比。
    pub extra_cost: f64,
}

impl LayoutEstimate {
    pub(super) fn cost(self) -> f64 {
        self.overlap + self.position_error + self.extra_cost
    }
}

struct Source {
    qmf: QmfAnalysis,
    samples: Box<[f64; LONG_BLOCK_LINES]>,
    states: Vec<(crate::ObjectPosition, f64)>,
    energy: f64,
    bands: [f64; AJOC_PARAMETER_BANDS],
}

impl Source {
    fn new() -> Self {
        Self {
            qmf: QmfAnalysis::new(),
            samples: Box::new([0.0; LONG_BLOCK_LINES]),
            states: Vec::new(),
            energy: 0.0,
            bands: [0.0; AJOC_PARAMETER_BANDS],
        }
    }

    fn block(&mut self, schedule: &ObjectSchedule, object: usize, start: i64) {
        self.states.clear();
        self.energy = 0.0;
        self.bands.fill(0.0);
        for (i, sample) in self.samples.iter_mut().enumerate() {
            if *sample == 0.0 {
                continue;
            }
            let at = start.saturating_add(i64::try_from(i).expect("帧内采样"));
            let (gain, position) = schedule.trajectory(object, at).expect("对象序号");
            *sample *= gain;
            let energy = *sample * *sample;
            self.energy += energy;
            match self.states.last_mut() {
                Some((p, e)) if *p == position => *e += energy,
                _ => self.states.push((position, energy)),
            }
        }
        let map = AjocBands::FULL.subband_bands();
        for slot in self.samples.as_chunks::<QMF_SUBBANDS>().0 {
            for (subband, band) in self.qmf.slot(slot).into_iter().zip(map) {
                *self.bands.get_mut(usize::from(band)).expect("表 28") +=
                    subband.re * subband.re + subband.im * subband.im;
            }
        }
        let total = self.bands.iter().sum::<f64>();
        if total > 0.0 {
            for value in &mut self.bands {
                *value *= self.energy / total;
            }
        } else {
            // 仅有末个采样发声时，QMF 末端的窗系数可能恰为零。
            self.bands.fill(self.energy / AJOC_PARAMETER_BANDS as f64);
        }
        self.samples.fill(0.0);
    }
}

#[derive(Clone, Copy, Default)]
struct Model {
    overlap: f64,
    position: f64,
}

impl Model {
    fn update<const N: usize>(&mut self, voices: &[Source]) {
        let mut all = [[0.0; AJOC_PARAMETER_BANDS]; N];
        let mut strongest = [[0.0_f64; AJOC_PARAMETER_BANDS]; N];
        for voice in voices.iter().filter(|v| v.energy > 0.0) {
            let mut power = [0.0; N];
            for &(pos, energy) in &voice.states {
                let gains = pan::<N>(pos);
                let mut center = [0.0; 3];
                for ((p, g), target) in power.iter_mut().zip(gains).zip(targets::<N>()) {
                    let share = g * g;
                    *p += energy * share / voice.energy;
                    for (dst, &c) in center.iter_mut().zip(target) {
                        *dst += share * c;
                    }
                }
                let source = [
                    f64::from(pos.x()) / 62.0,
                    f64::from(pos.y()) / 62.0,
                    f64::from(pos.z()) / 15.0,
                ];
                for (a, b) in source.into_iter().zip(center) {
                    self.position += energy * (a - b) * (a - b);
                }
            }
            for ((row, maxima), share) in all.iter_mut().zip(&mut strongest).zip(power) {
                for ((sum, max), energy) in row.iter_mut().zip(maxima).zip(&voice.bands) {
                    let value = share * energy;
                    *sum += value;
                    *max = max.max(value);
                }
            }
        }
        for (sum, max) in all.iter().flatten().zip(strongest.iter().flatten()) {
            self.overlap += sum - max;
        }
    }
}

struct Analyzer {
    schedule: ObjectSchedule,
    voices: Vec<Source>,
    models: [Model; 4],
    filled: usize,
    start: i64,
    energy: f64,
}

impl Analyzer {
    fn consume(&mut self, chunk: &[&[f32]]) -> crate::Result<()> {
        let length = chunk.first().map_or(0, |v| v.len());
        let mut offset = 0;
        while offset < length {
            let take = LONG_BLOCK_LINES
                .saturating_sub(self.filled)
                .min(length.saturating_sub(offset));
            for (object, pcm) in chunk.iter().enumerate() {
                let samples = pcm
                    .get(offset..offset.saturating_add(take))
                    .expect("已核对长度");
                let voice = self.voices.get_mut(object);
                let mut slots = voice.map(|v| v.samples.iter_mut().skip(self.filled));
                for (k, &x) in samples.iter().enumerate() {
                    if !x.is_finite() {
                        let sample = (self.start as u64)
                            .saturating_add(self.filled as u64)
                            .saturating_add(k as u64);
                        return Err(if slots.is_some() {
                            Error::NonFiniteObjectSample { object, sample }
                        } else {
                            Error::NonFiniteLfeSample { sample }
                        });
                    }
                    if let Some(dst) = &mut slots {
                        *dst.next().expect("当前块") = f64::from(x);
                    }
                }
            }
            self.filled = self.filled.saturating_add(take);
            offset = offset.saturating_add(take);
            if self.filled == LONG_BLOCK_LINES {
                self.commit();
            }
        }
        Ok(())
    }

    fn commit(&mut self) {
        for (index, source) in self.voices.iter_mut().enumerate() {
            source.block(&self.schedule, index, self.start);
            self.energy += source.energy;
        }
        let [five, seven, nine, eleven] = &mut self.models;
        five.update::<5>(&self.voices);
        seven.update::<7>(&self.voices);
        nine.update::<9>(&self.voices);
        eleven.update::<11>(&self.voices);
        self.filled = 0;
        self.start = self.start.saturating_add(LONG_BLOCK_LINES as i64);
    }
}

/// IEEE 浮点归约顺序固定为时刻、对象、列和带。相同内容以不同切块喂入时得到相同排序。
pub(super) fn preference<S: AjocPcmSource + ?Sized>(
    source: &mut S,
    objects: &[ObjectMetadata],
    config: AjocConfig,
) -> std::result::Result<(Vec<LayoutEstimate>, Fingerprint), SelectionError<S::Error>> {
    let schedule =
        ObjectSchedule::with_object_limit(objects, config.gain_ramps, MAX_DYNAMIC_AJOC_OBJECTS)
            .map_err(SelectionError::Invalid)?;
    let mut analysis = Analyzer {
        schedule,
        voices: objects.iter().map(|_| Source::new()).collect(),
        models: [Model::default(); 4],
        filled: 0,
        start: 0,
        energy: 0.0,
    };
    let fingerprint = visit(source, objects.len(), config.lfe, |block| {
        analysis.consume(block)
    })?;
    analysis
        .schedule
        .check_events_within(fingerprint.samples)
        .map_err(SelectionError::Invalid)?;
    if analysis.filled != 0 {
        analysis.commit();
    }
    let mut ranks = Vec::with_capacity(LAYOUTS.len());
    for (layout, model) in LAYOUTS.into_iter().zip(analysis.models) {
        let bands =
            written_bands_for(&config, objects.len(), layout).map_err(SelectionError::Invalid)?;
        // 用每列 ASF 16 位、每对象每带一位估算增加列的相对成本。真实大小靠试编核对。
        let extra_cost = match config.rate {
            RateControl::Fixed => 0.0,
            RateControl::Constant(rate) => {
                let extra = layout.channels().saturating_sub(5) as f64;
                let budget = f64::from(rate.bit_rate()) * LONG_BLOCK_LINES as f64
                    / f64::from(crate::SAMPLE_RATE);
                extra * (16.0 + bands.count() as f64 * objects.len() as f64) / budget
            }
        };
        let normalized = |x: f64| {
            if analysis.energy > 0.0 {
                x / analysis.energy
            } else {
                0.0
            }
        };
        ranks.push(LayoutEstimate {
            layout,
            position_error: normalized(model.position),
            overlap: normalized(model.overlap),
            extra_cost,
        });
    }
    ranks.sort_by(|a, b| {
        a.cost()
            .total_cmp(&b.cost())
            .then(a.layout.channels().cmp(&b.layout.channels()))
    });
    Ok((ranks, fingerprint))
}
