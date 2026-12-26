//! 仅用于复核候选重放。跨平台改变 PCM 分块、调度线程数及逐项重放次序。
#![forbid(unsafe_code)]
#[path = "../../../crates/macinencode-ac4-core/examples/support/scene_file.rs"]
mod scene_file;
#[path = "../../../crates/macinencode-ac4-core/examples/support/wav.rs"]
mod wav;

use ac4::program::{
    AjocPcmSource, AjocTrial, ParameterLocks, SelectionMode, TrialFailure, select_ajoc,
};
use ac4::{AjocCoreLayout, AjocEncoder, AjocOptions, AjocRouting, M3Config, ObjectMetadata};
use macinencode_ac4_core as ac4;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};

struct Data {
    pcm: Vec<Vec<f32>>,
    chunk: usize,
}

impl AjocPcmSource for Data {
    type Error = String;
    fn replay(&mut self, feed: &mut dyn FnMut(&[&[f32]]) -> bool) -> Result<(), Self::Error> {
        let n = self.pcm.first().unwrap().len();
        for start in (0..n).step_by(self.chunk) {
            let end = start.saturating_add(self.chunk).min(n);
            let slices: Vec<_> = self
                .pcm
                .iter()
                .map(|ch| ch.get(start..end).unwrap())
                .collect();
            if !feed(&slices) {
                break;
            }
        }
        Ok(())
    }
}

fn replay<const N: usize>(
    data: &Data,
    objects: &[ObjectMetadata],
    t: &AjocTrial,
    opts: AjocOptions,
) -> Result<Vec<Vec<u8>>, TrialFailure> {
    let mut encoder = AjocEncoder::<N>::with_options(t.config, objects, opts)
        .map_err(|error| TrialFailure { frame: None, error })?;
    let mut frames = Vec::new();
    let n = data.pcm.first().unwrap().len();
    // 选路和复核使用不同的块边界。
    let chunk = match data.chunk {
        8192 => 137,
        _ => 2159,
    };
    for begin in (0..n).step_by(chunk) {
        let end = begin.saturating_add(chunk).min(n);
        let parts: Vec<_> = data
            .pcm
            .iter()
            .map(|x| x.get(begin..end).unwrap())
            .collect();
        frames.extend(encoder.push(&parts).map_err(|error| TrialFailure {
            frame: Some(encoder.frames_written()),
            error,
        })?);
    }
    let (record, analysis) =
        encoder
            .finish_analyzed(&mut frames)
            .map_err(|error| TrialFailure {
                frame: Some(frames.len() as u64),
                error,
            })?;
    let summary = t.result.as_ref().unwrap();
    assert!(summary.matches_frames(&frames));
    assert_eq!(Some(&summary.quality), analysis.quality.as_ref());
    assert_eq!(summary.routing, analysis.routing);
    assert_eq!(record.iframes.len(), summary.entries);
    assert_eq!(record.md_compat, summary.md_compat);
    assert_eq!(record.bands.count(), summary.bands);
    Ok(frames)
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    assert_eq!(args.len(), 8);
    let path = Path::new(&args[1]);
    let out = PathBuf::from(&args[2]);
    let chunk = args[3].parse::<usize>().unwrap();
    let workers = args[4].parse::<usize>().unwrap();
    let rate =
        ac4::RateControl::Constant(ac4::ConstantBitRate::new(args[5].parse().unwrap()).unwrap());
    let mode = match args[6].as_str() {
        "quality" => SelectionMode::HighestQuality,
        "balanced" => SelectionMode::Balanced,
        _ => panic!("unknown mode"),
    };
    let aspx = match args[7].as_str() {
        "simple" => false,
        "aspx" => true,
        _ => panic!("unknown extension"),
    };
    let scene = scene_file::parse_scene(&std::fs::read_to_string(path).unwrap()).unwrap();
    let objects = scene.metadata();
    let lfe = scene.lfe.is_some();
    let mut data = Data {
        pcm: vec![Vec::new(); objects.len().saturating_add(usize::from(lfe))],
        chunk,
    };
    scene_file::ObjectInputs::open(path, &scene)
        .unwrap()
        .stream(|block| {
            for (dst, src) in data.pcm.iter_mut().zip(block) {
                dst.extend_from_slice(src);
            }
            Ok(())
        })
        .unwrap();
    let config = M3Config {
        downmix: ac4::AjocDownmix::Dynamic,
        aspx,
        lfe,
        scale_factor: 160,
        frame_limit_bytes: 16384,
        gain_ramps: scene.ramps,
        rate,
        allocation: ac4::CoreAllocation::Uniform,
        parameters: ac4::AjocParameterCoding::DENSE,
        dependency: ac4::FrameDependency {
            iframe_interval: NonZeroU32::new(4).unwrap(),
            time_differential: true,
            oamd_reuse: true,
        },
        md_compat: ac4::MdCompat::Minimum,
    };
    let opts = AjocOptions {
        routing: AjocRouting::Adaptive,
        estimate_quality: true,
        ..Default::default()
    };
    let selection = select_ajoc(
        &mut data,
        &objects,
        mode,
        config,
        opts,
        Some(ParameterLocks::default()),
    )
    .unwrap();
    let mut indices: Vec<_> = (0..selection.trials().len()).collect();
    if workers > 1 {
        indices.reverse();
    }
    let winner = selection.selected_index();
    let work = |&id: &usize| {
        let t = selection.trials().get(id).unwrap();
        let result = match t.layout {
            AjocCoreLayout::Five => replay::<5>(&data, &objects, t, opts),
            AjocCoreLayout::Seven => replay::<7>(&data, &objects, t, opts),
            AjocCoreLayout::Nine => replay::<9>(&data, &objects, t, opts),
            AjocCoreLayout::Eleven => replay::<11>(&data, &objects, t, opts),
        };
        assert_eq!(result.as_ref().err(), t.result.as_ref().err());
        if id == winner {
            let raw = result.unwrap();
            let edit = ac4::EditWindow {
                delay: ac4::M1_DELAY,
                samples: selection.summary().quality.samples,
            };
            let mp4 = ac4::write_dynamic_ajoc_mp4(&raw, edit, t.layout, objects.len(), lfe, rate)
                .unwrap();
            let mut ac41 = Vec::new();
            for f in raw {
                ac41.extend(ac4::write_sync_frame(&f).unwrap());
            }
            std::fs::write(out.join("scene.ac4"), ac41).unwrap();
            std::fs::write(out.join("scene.mp4"), mp4).unwrap();
        }
    };
    for batch in indices.chunks(workers) {
        std::thread::scope(|scope| {
            for id in batch {
                scope.spawn(|| work(id));
            }
        });
    }
    println!(
        "winner {winner} of {} {:?}",
        indices.len(),
        selection.ranking()
    );
    for trial in selection.trials() {
        println!(
            "{:?} {:?} {:?}",
            trial.layout,
            trial.config,
            trial.result.as_ref().map(|s| (
                &s.quality,
                s.routing,
                s.frames,
                s.bytes,
                s.entries,
                s.bands,
                s.md_compat
            ))
        );
    }
}
