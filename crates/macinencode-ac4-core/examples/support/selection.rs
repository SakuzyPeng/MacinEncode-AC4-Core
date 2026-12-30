//! ajoc_encode 的多遍输入与重放清单。候选选择本身在核心库内。

use super::{EncodeRequest, ObjectInputs, Scene};
use macinencode_ac4_core::program::{AjocPcmSource, AjocSelection, AjocTrial, ParameterLocks};
use macinencode_ac4_core::{
    AjocBandSelection, AjocDataPoints, AjocOptions, AjocQuantization, AjocRouting, CoreAllocation,
    MdCompat, PlaybackTarget, RateControl,
};
use std::fmt::Write;
use std::path::Path;

const TARGETS: [(&str, PlaybackTarget); 5] = [
    ("drp-default", PlaybackTarget::Drp43Default),
    ("drp-core", PlaybackTarget::Drp43Core),
    ("drp-objects", PlaybackTarget::Drp43Objects),
    ("iclforge-core", PlaybackTarget::IclForgeCore),
    ("iclforge-objects", PlaybackTarget::IclForgeObjects),
];

pub(super) fn playback(label: &str) -> Result<PlaybackTarget, String> {
    TARGETS
        .into_iter()
        .find_map(|(key, target)| (key == label).then_some(target))
        .ok_or_else(|| {
            format!(
                "unknown --playback target {label:?}, expected one of {}",
                TARGETS.map(|(key, _)| key).join(", ")
            )
        })
}

pub(super) struct Files<'a> {
    pub scene_path: &'a Path,
    pub scene: &'a Scene,
}

impl AjocPcmSource for Files<'_> {
    type Error = String;

    fn replay(&mut self, feed: &mut dyn FnMut(&[&[f32]]) -> bool) -> Result<(), String> {
        ObjectInputs::open(self.scene_path, self.scene)?.stream_until(|chunk| Ok(feed(chunk)))
    }
}

/// 比如 --keep sparse 明确要求使用未开启稀疏矩阵的缺省设置。
pub(super) fn locks(text: &str) -> Result<ParameterLocks, String> {
    let mut locks = ParameterLocks::default();
    for option in text.split(',') {
        let field = match option {
            "bands" => &mut locks.bands,
            "sparse" => &mut locks.sparse,
            "absent" => &mut locks.absent_objects,
            "coarse" => &mut locks.quantization,
            "two-points" => &mut locks.data_points,
            "decorrelators" => &mut locks.decorrelators,
            "reduce-bands" => &mut locks.reduce_bands,
            "smoothing" => &mut locks.smoothing,
            "refine-with-fill" => &mut locks.allocation,
            _ => return Err(format!("unknown --keep parameter {option:?}")),
        };
        if *field {
            return Err(format!("duplicate --keep parameter {option}"));
        }
        *field = true;
    }
    Ok(locks)
}

fn replay_flags(t: &AjocTrial, options: AjocOptions) -> String {
    let c = t.config;
    let p = c.parameters;
    let mut args = format!("--core-channels {}", t.layout.channels());
    if c.aspx {
        args.push_str(" --aspx");
    }
    if let RateControl::Constant(rate) = c.rate {
        write!(&mut args, " --cbr {}", rate.bit_rate() / 1000).unwrap();
    }
    if let MdCompat::Level(level) = c.md_compat {
        write!(&mut args, " --md-compat {level}").unwrap();
    }
    if let Some(target) = options.playback {
        let label = TARGETS
            .into_iter()
            .find_map(|(name, t)| (t == target).then_some(name))
            .expect("解析时只接受已知目标");
        write!(&mut args, " --playback {label}").unwrap();
    }
    match p.bands {
        AjocBandSelection::Automatic => args.push_str(" --bands auto"),
        AjocBandSelection::Fixed(b) => write!(&mut args, " --bands {}", b.count()).unwrap(),
    }
    if p.decorrelators > 0 {
        write!(&mut args, " --decorrelators {}", p.decorrelators).unwrap();
    }
    if p.smoothing > 0 {
        write!(&mut args, " --smoothing {}", p.smoothing).unwrap();
    }
    if c.dependency.iframe_interval.get() > 1 {
        write!(
            &mut args,
            " --iframe-interval {}",
            c.dependency.iframe_interval
        )
        .unwrap();
    }
    for (enabled, flag) in [
        (
            options.routing == AjocRouting::Adaptive,
            " --adaptive-downmix",
        ),
        (p.sparse, " --sparse"),
        (p.absent_objects, " --absent"),
        (p.quantization == AjocQuantization::Coarse, " --coarse"),
        (p.data_points == AjocDataPoints::Two, " --two-points"),
        (p.reduce_bands, " --reduce-bands"),
        (
            c.allocation == CoreAllocation::RefineWithFill,
            " --refine-with-fill",
        ),
        (c.dependency.time_differential, " --time-diff"),
        (c.dependency.oamd_reuse, " --oamd-reuse"),
    ] {
        if enabled {
            args.push_str(flag);
        }
    }
    args
}

pub(super) fn trials(rows: &[AjocTrial], options: AjocOptions) {
    for (index, trial) in rows.iter().enumerate() {
        let flags = replay_flags(trial, options);
        match &trial.result {
            Ok(summary) => {
                let show =
                    |x: Option<f64>| x.map_or_else(|| "silent".to_owned(), |v| format!("{v:.12}"));
                eprintln!(
                    "trial {index} ok minimum={} mean={} bytes={} | {flags}",
                    show(summary.quality.minimum_snr_db),
                    show(summary.quality.mean_snr_db),
                    summary.bytes
                );
            }
            Err(failure) => eprintln!(
                "trial {index} rejected frame={} {} | {flags}",
                failure
                    .frame
                    .map_or_else(|| "setup".to_owned(), |n| n.to_string()),
                failure.error
            ),
        }
    }
}

pub(super) fn report(choice: &AjocSelection, request: &EncodeRequest<'_>, verbose: bool) {
    let options = request.options;
    if verbose {
        for rank in choice.ranking() {
            eprintln!(
                "layout {} overlap={:.12} position={:.12} extra={:.12}",
                rank.layout.channels(),
                rank.overlap,
                rank.position_error,
                rank.extra_cost
            );
        }
        trials(choice.trials(), options);
        if let Some(reference) = choice.reference_index() {
            eprintln!("reference trial {reference}");
        }
    }
    eprintln!(
        "selected trial {} of {} (zero-based), scale factor {} | {}",
        choice.selected_index(),
        choice.trials().len(),
        request.config.scale_factor,
        replay_flags(choice.selected(), options)
    );
}
