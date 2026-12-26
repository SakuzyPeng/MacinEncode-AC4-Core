use super::*;
use crate::{
    AjocBandSelection, AjocBands, AjocDataPoints, AjocParameterCoding, AjocQuantization,
    ConstantBitRate, CoreAllocation, FrameDependency, GainRamps, MdCompat, RateControl,
    RoomPosition, Timeline,
};

const CONFIG: M3Config = M3Config {
    downmix: AjocDownmix::Dynamic,
    aspx: false,
    lfe: false,
    scale_factor: 160,
    frame_limit_bytes: 16384,
    gain_ramps: GainRamps::Reject,
    rate: RateControl::Fixed,
    allocation: CoreAllocation::Uniform,
    parameters: AjocParameterCoding::DENSE,
    dependency: FrameDependency::NONE,
    md_compat: MdCompat::Minimum,
};

fn fixed(x: f64, y: f64, z: f64) -> ObjectMetadata {
    ObjectMetadata {
        position: Timeline::fixed(RoomPosition { x, y, z }),
        gain_db: Timeline::fixed(0.0),
    }
}

#[test]
fn tuning_is_optional_and_preserves_locked_defaults() {
    let c = M3Config {
        rate: RateControl::Constant(ConstantBitRate::new(128_000).unwrap()),
        ..CONFIG
    };
    let cases = |locks| parameters::candidates(c, AjocCoreLayout::Five, 15, locks);
    assert_eq!(cases(None), [c]);
    let all = cases(Some(ParameterLocks::default()));
    assert_eq!(all.len(), 9);
    assert_eq!(all.first(), Some(&c));
    let locked = cases(Some(ParameterLocks {
        bands: true,
        data_points: true,
        decorrelators: true,
        allocation: true,
        ..Default::default()
    }));
    assert!(locked.len() > 1 && locked.len() < all.len());
    for p in locked {
        assert_eq!(
            p.parameters.bands,
            AjocBandSelection::Fixed(AjocBands::FULL)
        );
        assert_eq!(p.parameters.data_points, AjocDataPoints::One);
        assert_eq!(p.parameters.decorrelators, 0);
        assert_eq!(p.allocation, CoreAllocation::Uniform);
        assert_eq!(p.rate, c.rate);
        assert_eq!(p.dependency, c.dependency);
    }
}

#[test]
fn explicit_parameters_are_not_overridden_or_combined_illegally() {
    let test = M3Config {
        lfe: true,
        aspx: true,
        rate: RateControl::Constant(ConstantBitRate::new(768000).unwrap()),
        parameters: AjocParameterCoding {
            quantization: AjocQuantization::Coarse,
            data_points: AjocDataPoints::Two,
            bands: AjocBands::new(9).unwrap().into(),
            decorrelators: 2,
            smoothing: 6,
            ..AjocParameterCoding::DENSE
        },
        ..CONFIG
    };
    let rows = parameters::candidates(
        test,
        AjocCoreLayout::Seven,
        2,
        Some(ParameterLocks::default()),
    );
    for (i, p) in rows.iter().enumerate() {
        assert!(p.lfe && p.aspx);
        assert!(!p.parameters.reduce_bands);
        let fixed = AjocParameterCoding {
            sparse: false,
            absent_objects: false,
            ..p.parameters
        };
        assert_eq!(fixed, test.parameters);
        assert!(!rows.iter().take(i).any(|row| row == p));
    }
    let old_auto = M3Config {
        rate: RateControl::Constant(ConstantBitRate::new(128000).unwrap()),
        parameters: AjocParameterCoding {
            bands: AjocBandSelection::Automatic,
            ..CONFIG.parameters
        },
        ..CONFIG
    };
    assert_eq!(
        parameters::candidates(
            old_auto,
            AjocCoreLayout::Five,
            15,
            Some(ParameterLocks::default())
        ),
        [old_auto]
    );
}

#[test]
fn selection_protects_the_worst_before_comparing_means() {
    let mut source: &[&[f32]] = &[];
    let mut search = Search::new(&mut source, &[], CONFIG, AjocOptions::default(), None).unwrap();
    for (mean, min) in [
        (8.0, 3.0),
        (10.0, 3.0),
        (12.0, 2.0),
        (9.0, 5.0),
        (11.0, 2.9999999999),
    ] {
        let quality = QualityEstimate {
            object_snr_db: vec![Some(min), Some(2.0 * mean - min)],
            minimum_snr_db: Some(min),
            mean_snr_db: Some(mean),
            samples: 1,
        };
        search.trials.push(AjocTrial {
            layout: AjocCoreLayout::Five,
            config: CONFIG,
            result: Ok(TrialSummary {
                quality,
                routing: None,
                frames: 2,
                bytes: 256,
                entries: 2,
                bands: 23,
                md_compat: 1,
                replay_hash: 0,
            }),
        });
    }
    assert_eq!(search.best(0..5, Some(0)), Some(1));
    assert_eq!(search.best((0..5).rev(), Some(0)), Some(1));
    assert_eq!(search.best(0..5, None), Some(2));
}

#[derive(Debug)]
struct Replay {
    data: Vec<f32>,
    pass: usize,
    mutate: bool,
    fail: bool,
}

impl AjocPcmSource for Replay {
    type Error = &'static str;
    fn replay(
        &mut self,
        feed: &mut dyn FnMut(&[&[f32]]) -> bool,
    ) -> std::result::Result<(), Self::Error> {
        if self.fail {
            return Err("input failure");
        }
        self.pass = self.pass.saturating_add(1);
        if self.mutate && self.pass == 2 {
            *self.data.first_mut().unwrap() = 0.2;
        }
        for slice in self.data.chunks(self.pass.saturating_mul(57)) {
            if !feed(&[slice]) {
                break;
            }
        }
        Ok(())
    }
}

#[test]
fn candidate_replay_checks_content_not_chunk_boundaries() {
    let meta = [fixed(-1.0, 0.0, 1.0)];
    let layout = AjocCoreLayout::Seven;
    let choose = |source: &mut Replay| {
        tune_ajoc(
            source,
            &meta,
            layout,
            CONFIG,
            AjocOptions::default(),
            ParameterLocks::default(),
        )
    };
    let mut source = Replay {
        data: vec![0.01; 1100],
        pass: 0,
        mutate: false,
        fail: true,
    };
    assert!(matches!(
        choose(&mut source),
        Err(SelectionError::Input("input failure"))
    ));
    source.fail = false;
    source.mutate = true;
    assert!(matches!(
        choose(&mut source),
        Err(SelectionError::ChangedInput)
    ));
    source.mutate = false;
    let selection = choose(&mut source).unwrap();
    let mut encoder = AjocEncoder::<7>::new(selection.selected().config, &meta).unwrap();
    let mut frames = encoder.push(&[&source.data]).unwrap();
    encoder.finish_into(&mut frames).unwrap();
    assert!(selection.summary().matches_frames(&frames));
    frames.pop();
    assert!(!selection.summary().matches_frames(&frames));
    source.data.clear();
    assert!(matches!(choose(&mut source), Err(SelectionError::Empty)));
}

#[test]
fn config_refusals_do_not_hide_bad_audio() {
    let data = [0.0, f32::NAN];
    let mut slices: &[&[f32]] = &[&data];
    let meta = [fixed(0.0, 0.0, 0.0)];
    let mut choose = |config| {
        tune_ajoc(
            &mut slices,
            &meta,
            AjocCoreLayout::Eleven,
            config,
            AjocOptions::default(),
            ParameterLocks::default(),
        )
    };
    assert!(matches!(
        choose(CONFIG),
        Err(SelectionError::Invalid(Error::NonFiniteObjectSample {
            object: 0,
            sample: 1
        }))
    ));
    assert!(matches!(
        choose(M3Config {
            downmix: AjocDownmix::Static,
            ..CONFIG
        }),
        Err(SelectionError::RequiresDynamicCore)
    ));
    let Err(SelectionError::NoCandidate(rows)) = choose(M3Config {
        md_compat: MdCompat::Level(3),
        ..CONFIG
    }) else {
        panic!("应当在读取前拒绝等级")
    };
    assert_eq!(rows.len(), 1);
    assert!(matches!(
        rows.first().unwrap().result,
        Err(TrialFailure {
            frame: None,
            error: Error::UnsupportedMdCompat { minimum: 7, .. }
        })
    ));
}
