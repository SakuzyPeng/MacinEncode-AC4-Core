//! ADM BWF 输入。格式解析与聚类由上游库负责，按需重放相同的聚类方案。
use macin_atmos::{LossPolicy, adm::AdmReader};
use macincluster_audio_atmos::{BedChannel, Chunk, Options, Source};
use macincluster_audio_core::{
    ClusterConfig, ClusterPlan, EnergyMeter, Planning, Position, SceneInfo, plan,
};
use macinencode_ac4_core::{
    Event, FRAME_LENGTH, ObjectGain, ObjectMetadata, ObjectPosition, RoomPosition, SAMPLE_RATE,
    Timeline,
    oamd::{BLOCK_OFFSET_UNIT, MAX_OAMD_BLOCKS},
    scene::MAX_EVENT_SAMPLE,
};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

const READ_FRAMES: usize = 8192;
const BLOCK: u64 = 1024;
const FRAME: u64 = FRAME_LENGTH as u64;
const GRID: u64 = BLOCK_OFFSET_UNIT as u64;
const MOTION_STEP: u64 = 512;

#[derive(Clone, Copy, Debug)]
pub(crate) enum Level {
    Three,
    Four,
}

impl Level {
    fn budget(self) -> usize {
        match self {
            Self::Three => 15,
            Self::Four => 20,
        }
    }
}

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[derive(Debug)]
struct Span {
    start: u64,
    end: u64,
    gain: f64,
}

/// 聚类适配器给出原始 LFE，ADM 床的增益、静音和生效区间还须在旁路上单独应用。
#[derive(Debug, Default)]
struct Lfe(Vec<Span>);

impl Lfe {
    fn read(path: &Path, frames: u64) -> Result<Self> {
        let reader = AdmReader::open(path, LossPolicy::Reject)?;
        let spec = reader.spec();
        let timing = spec.bed_timing.unwrap_or_default();
        let origin = timing.start.unwrap_or(0);
        let end = |start: u64, duration: Option<u64>, limit: u64| -> Result<u64> {
            Ok(match duration {
                Some(length) => start
                    .checked_add(length)
                    .ok_or("ADM bed timing overflow")?
                    .min(limit),
                None => limit,
            })
        };
        let until = end(origin, timing.duration, frames)?;
        let first = spec.bed_blocks.iter().flatten().cloned().map(Ok);
        let mut spans = Vec::new();
        for block in first.chain(reader.bed_blocks()) {
            let block = block?;
            if block.channel != BedChannel::Lfe as usize {
                continue;
            }
            let start = origin
                .checked_add(block.timing.start.unwrap_or(0))
                .ok_or("LFE start overflow")?;
            let end = end(start, block.timing.duration, until)?;
            let gain = spec
                .bed_adm
                .effective_gain(block.gain.unwrap_or_default())?
                .linear();
            if !gain.is_finite() {
                return Err("non-finite LFE gain".into());
            }
            if start < end && gain != 0.0 {
                spans.push(Span { start, end, gain });
            }
        }
        Ok(Self(spans))
    }

    fn apply(&self, start: u64, pcm: &[f32], output: &mut Vec<f32>) -> Result<()> {
        output.clear();
        let mut spans = self
            .0
            .iter()
            .skip(self.0.partition_point(|s| s.end <= start))
            .peekable();
        for (index, sample) in pcm.iter().enumerate() {
            let at = start
                .checked_add(index.try_into()?)
                .ok_or("LFE sample overflow")?;
            while spans.peek().is_some_and(|s| s.end <= at) {
                spans.next();
            }
            let gain = spans
                .peek()
                .filter(|s| s.start <= at)
                .map_or(0.0, |s| s.gain);
            let scaled = (f64::from(*sample) * gain) as f32;
            if !scaled.is_finite() {
                return Err(format!("non-finite LFE sample at {at}").into());
            }
            output.push(scaled);
        }
        Ok(())
    }
}

/// 选择整数 dB 元数据，把剩余倍率乘回 PCM。超出可补偿的净空时报错。
fn gain_split(gain: f64, peak: f32) -> Result<(f64, f64)> {
    if !gain.is_finite() || gain < 0.0 || !peak.is_finite() || peak < 0.0 {
        return Err("invalid ADM gain or peak".into());
    }
    if gain == 0.0 {
        return Ok((f64::NEG_INFINITY, 0.0));
    }
    let first = libm::round(20.0 * libm::log10(gain)).clamp(-49.0, 15.0) as i8;
    for db in first..=15 {
        let scale = gain / ObjectGain::from_db(db)?.linear();
        if scale.is_finite() && f64::from(peak) * scale <= 1.0 {
            return Ok((f64::from(db), scale));
        }
    }
    Err("object peak requires more than +15 dB compensation".into())
}

/// 按编码器接受的标准精度舍入房间坐标，见 ADR-0004 第 4 条。
fn quantize(position: Position) -> RoomPosition {
    let xy = f64::from(ObjectPosition::MAX_XY) / 2.0;
    let z = f64::from(ObjectPosition::MAX_Z);
    RoomPosition {
        x: (position.x() * xy).round() / xy,
        y: (position.y() * xy).round() / xy,
        z: (position.z() * z).round() / z,
    }
}

/// 所有对象共用更新时间。保留落在网格内的跳变，对渐变取样；仅在更新过密的帧使用固定步长。
fn update_samples(scene: &SceneInfo) -> Result<Vec<u64>> {
    let mut frames = BTreeMap::<u64, BTreeSet<u64>>::new();
    let mut sampled = false;
    let mut insert = |sample: u64| {
        let at = sample
            .div_ceil(GRID)
            .checked_mul(GRID)
            .ok_or("position offset overflow")?;
        if at < scene.frames() && at != 0 {
            frames.entry(at / FRAME).or_default().insert(at);
        }
        Ok::<_, Box<dyn std::error::Error>>(())
    };
    for object in scene.objects() {
        let mut events = object.position().events().iter().peekable();
        while let Some(event) = events.next() {
            sampled |= event.ramp_samples > 0 || !event.sample.is_multiple_of(GRID);
            insert(event.sample)?;
            let last = events.peek().map_or(scene.frames(), |next| next.sample);
            let end = event
                .sample
                .checked_add(event.ramp_samples)
                .ok_or("position duration overflow")?
                .min(last);
            if event.ramp_samples > 0 {
                let mut at = event.sample;
                while at < end {
                    at = at
                        .checked_add(MOTION_STEP)
                        .ok_or("position update overflow")?
                        .min(end);
                    insert(at)?;
                }
            }
        }
    }
    let mut samples = Vec::new();
    let mut dense = 0_usize;
    for (frame, mut times) in frames {
        let start = frame.checked_mul(FRAME).ok_or("frame position overflow")?;
        times.insert(start);
        if times.len() > MAX_OAMD_BLOCKS {
            dense = dense.saturating_add(1);
            let last = *times.last().ok_or("missing position update")?;
            samples.extend((start..last).step_by(MOTION_STEP as usize));
            samples.push(last);
        } else {
            samples.extend(times);
        }
    }
    if sampled || dense != 0 {
        eprintln!(
            "ADM motion sampled as position steps (32-sample grid, up to 512 samples per ramp step, {dense} dense frames)"
        );
    }
    Ok(samples)
}

#[derive(Debug)]
pub(crate) struct Master {
    source: Source,
    plan: ClusterPlan,
    lfe: Option<Lfe>,
    gains: Vec<(f64, f64)>,
}

impl Master {
    pub fn open(path: &Path, level: Level) -> Result<Self> {
        let source = Source::open_adm(path, Options::default())?;
        let info = source.info();
        if info.sample_rate() != SAMPLE_RATE || !(1..=MAX_EVENT_SAMPLE).contains(&info.frames()) {
            return Err(format!(
                "expected nonempty 48 kHz ADM, found {} Hz, {} samples",
                info.sample_rate(),
                info.frames()
            )
            .into());
        }
        if info.objects().is_empty() {
            return Err("ADM has no full-band sources".into());
        }
        let report = source.report();
        for item in &report.diagnostics {
            eprintln!("ADM {}: {}", item.field, item.message);
        }
        if !report.sized.is_empty() || !report.diffuse.is_empty() {
            eprintln!(
                "warning: encoding point sources, omitting extent on {} and diffuse on {} input objects",
                report.sized.len(),
                report.diffuse.len()
            );
        }
        let lfe = Lfe::read(path, info.frames())?;
        let mut has_lfe = false;
        let mut meter = EnergyMeter::new(info, BLOCK)?;
        let mut chunk = Chunk::default();
        let mut bass = Vec::new();
        let mut audio = source.audio()?;
        loop {
            let start = audio.position();
            if audio.read(READ_FRAMES, &mut chunk)? == 0 {
                break;
            }
            meter.push(&chunk.scene())?;
            if !has_lfe && !lfe.0.is_empty() {
                lfe.apply(start, chunk.bed(BedChannel::Lfe), &mut bass)?;
                has_lfe = bass.iter().any(|&v| v != 0.0);
            }
        }
        drop(audio);
        let plan = plan(
            info,
            &meter.finish()?,
            ClusterConfig {
                budget: level.budget(),
                block_frames: BLOCK,
                crossfade_frames: 96,
                planning: Planning::Global {
                    switch_penalty: 2.0,
                    iterations: 64,
                },
                diffuse: Default::default(),
            },
        )?;
        let objects = plan.output().objects();
        eprintln!(
            "ADM: {} full-band sources ({} bed channels) -> {} objects, budget {}, separate LFE: {}, {} samples",
            info.objects().len(),
            report.bed.len(),
            objects.len(),
            level.budget(),
            has_lfe,
            info.frames()
        );
        let peaks = source.peaks(&plan)?;
        let gains = objects
            .iter()
            .zip(peaks)
            .map(|(object, peak)| gain_split(object.gain(), peak))
            .collect::<Result<_>>()?;
        Ok(Self {
            source,
            plan,
            lfe: has_lfe.then_some(lfe),
            gains,
        })
    }

    pub fn samples(&self) -> u64 {
        self.source.info().frames()
    }
    pub fn has_lfe(&self) -> bool {
        self.lfe.is_some()
    }

    pub fn metadata(&self) -> std::result::Result<Vec<ObjectMetadata>, String> {
        let scene = self.plan.output();
        let samples = update_samples(scene).map_err(|e| e.to_string())?;
        Ok(scene
            .objects()
            .iter()
            .zip(&self.gains)
            .map(|(obj, &(db, _))| {
                let curve = obj.position();
                let mut previous = quantize(curve.at(0));
                let mut position = Timeline::fixed(previous);
                if !curve.is_constant() {
                    for &sample in &samples {
                        let target = quantize(curve.at(sample));
                        if target != previous {
                            position.events.push(Event {
                                sample,
                                duration: 0,
                                target,
                            });
                            previous = target;
                        }
                    }
                }
                ObjectMetadata {
                    position,
                    gain_db: Timeline::fixed(db),
                }
            })
            .collect())
    }

    pub fn stream(
        &self,
        mut feed: impl FnMut(&[&[f32]]) -> std::result::Result<bool, String>,
    ) -> std::result::Result<(), String> {
        let mut audio = self.source.audio().map_err(|e| e.to_string())?;
        let mut renderer = self.plan.renderer();
        let mut chunk = Chunk::default();
        let mut buffers = vec![vec![0.0_f32; READ_FRAMES]; self.gains.len()];
        let mut bass = Vec::new();
        loop {
            let start = audio.position();
            let n = audio
                .read(READ_FRAMES, &mut chunk)
                .map_err(|e| e.to_string())?;
            if n == 0 {
                break;
            }
            let mut targets = buffers
                .iter_mut()
                .map(|v| v.get_mut(..n).ok_or("ADM read exceeds buffer"))
                .collect::<std::result::Result<Vec<_>, _>>()?;
            renderer
                .render(&chunk.scene(), &mut targets)
                .map_err(|e| e.to_string())?;
            for (pcm, &(_, scale)) in targets.iter_mut().zip(&self.gains) {
                if scale != 1.0 {
                    for value in pcm.iter_mut() {
                        *value = (f64::from(*value) * scale) as f32;
                    }
                }
            }
            let mut slices: Vec<&[f32]> = targets.iter().map(|pcm| &**pcm).collect();
            if let Some(lfe) = &self.lfe {
                lfe.apply(start, chunk.bed(BedChannel::Lfe), &mut bass)
                    .map_err(|e| e.to_string())?;
                slices.push(&bass);
            }
            if !feed(&slices)? {
                break;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use macincluster_audio_core::{ObjectId, ObjectInfo, PositionEvent, PositionTimeline};

    #[test]
    fn gain_and_pcm_preserve_linear_amplitude_without_clipping() {
        assert_eq!(gain_split(0., 1.).unwrap(), (f64::NEG_INFINITY, 0.));
        for (gain, peak) in [(0.0001, 0.5), (0.67, 0.4), (1., 1.), (1., 1.6), (2., 2.5)] {
            let (db, scale) = gain_split(gain, peak).unwrap();
            assert!(f64::from(peak) * scale <= 1.);
            let decoded = ObjectGain::from_db(db as i8).unwrap().linear();
            assert!((scale * decoded - gain).abs() < 1e-12);
        }
        assert!(gain_split(1., 6.).is_err());
        assert!(gain_split(f64::NAN, 0.5).is_err());
    }

    #[test]
    fn independent_lfe_applies_only_its_active_spans_across_chunks() {
        let track = Lfe(vec![
            Span {
                start: 1,
                end: 3,
                gain: 0.5,
            },
            Span {
                start: 4,
                end: 7,
                gain: 2.0,
            },
        ]);
        let mut out = vec![];
        track.apply(0, &[0.5; 2], &mut out).unwrap();
        assert_eq!(out, [0.0, 0.25]);
        track.apply(2, &[0.5; 6], &mut out).unwrap();
        assert_eq!(out, [0.25, 0., 1., 1., 1., 0.]);
        assert!(track.apply(u64::MAX, &[0.; 2], &mut out).is_err());
    }

    #[test]
    fn sparse_jumps_keep_their_times_and_dense_frames_fit_the_shared_grid() {
        let target = Position::new(0.33, -0.8, 0.5).unwrap();
        let start = Position::new(0., 0., 0.).unwrap();
        let events = (1..=12)
            .map(|i| PositionEvent {
                sample: 32 * i,
                ramp_samples: 0,
                target: if i % 2 == 0 { start } else { target },
            })
            .chain([
                PositionEvent {
                    sample: 2080,
                    ramp_samples: 0,
                    target,
                },
                PositionEvent {
                    sample: 2101,
                    ramp_samples: 1000,
                    target: start,
                },
            ])
            .collect();
        let curve = PositionTimeline::new(start, events).unwrap();
        let scene =
            SceneInfo::new(48_000, 4096, vec![ObjectInfo::new(ObjectId(7), curve)]).unwrap();
        let times = update_samples(&scene).unwrap();
        assert!(times.contains(&2080) && times.contains(&2112) && times.contains(&3104));
        for frame in [0, 1] {
            assert!(times.iter().filter(|s| **s / FRAME == frame).count() <= MAX_OAMD_BLOCKS);
        }
        assert!(
            times
                .iter()
                .all(|s| s.is_multiple_of(GRID) && *s < scene.frames())
        );
        let position = quantize(target);
        assert_eq!(
            (position.x, position.y, position.z),
            (10. / 31., -25. / 31., 8. / 15.)
        );
    }
}
