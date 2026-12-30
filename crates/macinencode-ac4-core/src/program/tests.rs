use super::*;
use crate::{
    AjocBandSelection, AjocBands, AjocDataPoints, AjocParameterCoding, AjocQuantization,
    ConstantBitRate, CoreAllocation, FrameDependency, GainRamps, MdCompat, RateControl,
    RoomPosition, Timeline,
};

const CONFIG: AjocConfig = AjocConfig {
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
    let c = AjocConfig {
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
    let test = AjocConfig {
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
    let old_auto = AjocConfig {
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
        choose(AjocConfig {
            downmix: AjocDownmix::Static,
            ..CONFIG
        }),
        Err(SelectionError::RequiresDynamicCore)
    ));
    let Err(SelectionError::NoCandidate(rows)) = choose(AjocConfig {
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

#[test]
fn analysis_only_weights_audible_trajectories_and_includes_the_last_sample() {
    let front = fixed(0.0, 1.0, 0.0);
    let mut high = fixed(-1.0, 1.0, 1.0);
    let horizontal = [0.001; 4097];
    let mut height = [0.0; 4097];
    let rank = |v: &ObjectMetadata, data: &[f32]| {
        let mut pcm: &[&[f32]] = &[&horizontal, data];
        analyze::preference(&mut pcm, &[front.clone(), v.clone()], CONFIG)
            .unwrap()
            .0
    };
    let silent = rank(&high, &height);
    assert_eq!(silent.first().unwrap().layout, AjocCoreLayout::Five);
    *height.last_mut().unwrap() = 0.2;
    let sounding = rank(&high, &height);
    assert_eq!(sounding.first().unwrap().layout, AjocCoreLayout::Nine);
    high.gain_db = Timeline::fixed(f64::NEG_INFINITY);
    assert_eq!(rank(&high, &height), silent);
    high.gain_db.events.push(crate::Event {
        sample: 4096,
        duration: 0,
        target: 0.0,
    });
    assert_eq!(rank(&high, &height), sounding);
}

#[test]
fn shared_energy_is_measured_per_band_and_time_window() {
    let p = fixed(0.0, 1.0, 0.0);
    let data = [0.01; 4096];
    let overlap = |other: &[f32]| {
        let mut pcm: &[&[f32]] = &[&data, other];
        analyze::preference(&mut pcm, &[p.clone(), p.clone()], CONFIG)
            .unwrap()
            .0
            .first()
            .unwrap()
            .overlap
    };
    assert!((overlap(&data) - 0.5).abs() < 1e-12);
    let high: Vec<_> = data
        .into_iter()
        .zip([1.0, -1.0].into_iter().cycle())
        .map(|(a, b)| a * b)
        .collect();
    assert!(overlap(&high) < 0.01);
    assert_eq!(overlap(&[0.0; 4096]), 0.0);
}

#[test]
fn highest_replays_balanced_and_skips_unsupported_widths_before_reading() {
    let meta = [fixed(-1.0, 1.0, 1.0)];
    let config = AjocConfig {
        md_compat: MdCompat::Level(3),
        ..CONFIG
    };
    let mut src = Replay {
        data: vec![0.01; 2331],
        pass: 0,
        mutate: false,
        fail: false,
    };
    let opts = AjocOptions::default();
    let highest = select_ajoc(
        &mut src,
        &meta,
        SelectionMode::HighestQuality,
        config,
        opts,
        None,
    )
    .unwrap();
    assert_eq!(src.pass, 4); // 一遍预分析、三个允许的路数各一遍
    assert_eq!(highest.trials().len(), 4);
    assert_eq!(highest.ranking().len(), 3);
    assert!(highest.trials().iter().all(|t| t.config == config));
    assert!(
        highest
            .trials()
            .iter()
            .any(|t| t.layout == AjocCoreLayout::Eleven
                && matches!(
                    t.result,
                    Err(TrialFailure {
                        frame: None,
                        error: Error::UnsupportedMdCompat { minimum: 7, .. }
                    })
                ))
    );
    let mut plain: &[&[f32]] = &[&src.data];
    let balanced = select_ajoc(
        &mut plain,
        &meta,
        SelectionMode::Balanced,
        config,
        opts,
        None,
    )
    .unwrap();
    assert_eq!(highest.ranking(), balanced.ranking());
    assert_eq!(
        highest.trials().get(highest.reference_index().unwrap()),
        Some(balanced.selected())
    );
    assert!(highest.summary().quality.minimum_snr_db >= balanced.summary().quality.minimum_snr_db);
    assert!(highest.summary().quality.mean_snr_db >= balanced.summary().quality.mean_snr_db);
    // 在新的搜索中倒序试编后再做选择，已完成的候选不能重读或继承历史。
    let mut reversed = Search::new(&mut plain, &meta, config, opts, None).unwrap();
    reversed.analyze().unwrap();
    for layout in analyze::LAYOUTS.into_iter().rev() {
        reversed.attempt(layout, config).unwrap();
    }
    let first = reversed.balanced().unwrap();
    let selected = reversed.highest(first).unwrap();
    let choice = reversed.finish(selected).unwrap();
    assert_eq!(choice.selected(), highest.selected());
    for t in highest.trials() {
        assert!(choice.trials().contains(t));
    }
}

#[test]
fn automatic_modes_preserve_common_input_errors_and_reject_all_incompatible_layouts() {
    let mut src = Replay {
        data: vec![0.0; 2100],
        pass: 0,
        mutate: true,
        fail: false,
    };
    let mut meta = [fixed(0.0, 1.0, 0.0)];
    let choose = |s: &mut Replay, objects: &[ObjectMetadata], config| {
        select_ajoc(
            s,
            objects,
            SelectionMode::Balanced,
            config,
            AjocOptions::default(),
            None,
        )
    };
    assert!(matches!(
        choose(&mut src, &meta, CONFIG),
        Err(SelectionError::ChangedInput)
    ));
    *src.data.last_mut().unwrap() = f32::INFINITY;
    assert!(matches!(
        choose(&mut src, &meta, CONFIG),
        Err(SelectionError::Invalid(Error::NonFiniteObjectSample {
            object: 0,
            sample: 2099
        }))
    ));
    let before = src.pass;
    let rejected = choose(
        &mut src,
        &meta,
        AjocConfig {
            md_compat: MdCompat::Level(6),
            ..CONFIG
        },
    );
    assert!(
        matches!(rejected,Err(SelectionError::NoCandidate(v)) if v.len()==4 && v.iter().all(|t|t.result.as_ref().unwrap_err().frame.is_none()))
    );
    assert_eq!(before, src.pass);
    *src.data.last_mut().unwrap() = 0.0;
    meta[0].gain_db.events.push(crate::Event {
        sample: 2100,
        duration: 0,
        target: -6.0,
    });
    assert!(matches!(
        choose(&mut src, &meta, CONFIG),
        Err(SelectionError::Invalid(Error::Metadata {
            sample: 2100,
            issue: crate::MetadataIssue::EventAfterInput,
            ..
        }))
    ));
}

#[test]
fn silence_uses_a_stable_reference_and_does_not_invent_scores() {
    let meta = [fixed(-1.0, -1.0, 1.0)];
    let mut pcm: &[&[f32]] = &[&[0.0; 250]];
    for mode in [SelectionMode::Balanced, SelectionMode::HighestQuality] {
        let result =
            select_ajoc(&mut pcm, &meta, mode, CONFIG, AjocOptions::default(), None).unwrap();
        assert_eq!(result.selected().layout, AjocCoreLayout::Five);
        assert_eq!(result.summary().quality.object_snr_db, [None]);
        assert_eq!(result.summary().quality.mean_snr_db, None);
        assert_eq!(
            result.trials().len(),
            if mode == SelectionMode::Balanced {
                1
            } else {
                4
            }
        );
    }
}

#[test]
fn only_the_last_drain_frame_exceeds_the_preferred_layout_budget() {
    let mut object = fixed(-1.0, 1.0, 1.0);
    for i in 1_u64..=6 {
        let z = f64::from(i % 2 == 1);
        let x = 1.0 - 2.0 * z;
        object.position.events.push(crate::Event {
            sample: 2048_u64.saturating_add(32_u64.saturating_mul(i)),
            duration: 0,
            target: RoomPosition { x, y: -x, z },
        });
    }
    let meta = vec![object; 6];
    let mut data = vec![0.0_f32; 2688];
    for (i, sample) in data.iter_mut().take(2048).enumerate() {
        *sample = (0.01 * libm::sin(core::f64::consts::TAU * i as f64 / 64.0)) as f32;
    }
    let silence = [0.0; 2688];
    let slices: &[&[f32]] = &[&data, &silence, &silence, &silence, &silence, &silence];
    let mut source = slices;
    let config = AjocConfig {
        parameters: AjocParameterCoding {
            bands: AjocBands::new(7).unwrap().into(),
            sparse: true,
            absent_objects: true,
            ..AjocParameterCoding::DENSE
        },
        rate: RateControl::Constant(ConstantBitRate::new(45000).unwrap()),
        ..CONFIG
    };
    let selection = select_ajoc(
        &mut source,
        &meta,
        SelectionMode::Balanced,
        config,
        AjocOptions::default(),
        None,
    )
    .unwrap();
    assert_eq!(
        selection.ranking().first().unwrap().layout,
        AjocCoreLayout::Nine
    );
    let nine = selection
        .trials()
        .iter()
        .find(|t| t.layout == AjocCoreLayout::Nine)
        .unwrap();
    assert!(matches!(
        nine.result,
        Err(TrialFailure {
            frame: Some(2),
            error: Error::ConstantRateBudgetExceeded {
                frame: 2,
                budget_bytes: 240,
                required_bytes: 261
            }
        })
    ));
    assert_eq!(selection.selected().layout, AjocCoreLayout::Five);
    let mut encoder = AjocEncoder::<5>::new(config, &meta).unwrap();
    let mut frames = encoder.push(slices).unwrap();
    encoder.finish_into(&mut frames).unwrap();
    assert_eq!(frames.len(), 3);
    assert!(selection.summary().matches_frames(&frames));
    let Err(SelectionError::NoCandidate(trials)) = select_ajoc(
        &mut source,
        &meta,
        SelectionMode::HighestQuality,
        AjocConfig {
            rate: RateControl::Constant(ConstantBitRate::new(40000).unwrap()),
            ..config
        },
        AjocOptions::default(),
        None,
    ) else {
        panic!("所有候选均应在末帧超预算")
    };
    assert_eq!(trials.len(), 4);
    assert!(trials.iter().all(|row| matches!(
        row.result,
        Err(TrialFailure {
            frame: Some(2),
            error: Error::ConstantRateBudgetExceeded { frame: 2, .. }
        })
    )));
}

#[test]
fn strict_playback_preserves_counts_modes_and_explicit_experimental_levels() {
    use crate::{PlaybackStatus, PlaybackTarget};
    let meta = vec![fixed(-1.0, 1.0, 0.0); 20];
    let options = |target| AjocOptions {
        playback: Some(target),
        ..Default::default()
    };
    let default = options(PlaybackTarget::Drp43Default);
    let explicit = options(PlaybackTarget::Drp43Objects);
    let experiment = AjocConfig {
        md_compat: MdCompat::Level(4),
        ..CONFIG
    };
    let unavailable = AjocEncoder::<5>::with_options(CONFIG, &meta, default).unwrap_err();
    assert!(matches!(
        unavailable,
        Error::PlaybackUnavailable {
            target: PlaybackTarget::Drp43Default,
            profile: crate::AjocPlayback {
                objects: 20,
                md_compat: 7,
                ..
            },
            status: PlaybackStatus::Silent
        }
    ));
    assert!(AjocEncoder::<11>::with_options(experiment, &meta, explicit).is_ok());
    assert!(matches!(
        AjocEncoder::<9>::with_options(experiment, &meta, default),
        Err(Error::PlaybackUnavailable {
            status: PlaybackStatus::Silent,
            ..
        })
    ));
    assert!(
        AjocEncoder::<11>::with_options(CONFIG, &meta, options(PlaybackTarget::IclForgeObjects))
            .is_ok()
    );
    // 即使输入源本身不可读，全部布局已确认静音时也不应打开它或更改对象数。
    let mut unread = Replay {
        data: vec![],
        pass: 0,
        mutate: false,
        fail: true,
    };
    for mode in [SelectionMode::Balanced, SelectionMode::HighestQuality] {
        for tune in [None, Some(ParameterLocks::default())] {
            let err = select_ajoc(&mut unread, &meta, mode, CONFIG, explicit, tune).unwrap_err();
            let SelectionError::NoCandidate(rows) = err else {
                panic!("不能读取输入或改写为等级 4")
            };
            assert_eq!(rows.len(), 4);
            for trial in rows {
                assert_eq!(trial.config.md_compat, MdCompat::Minimum);
                assert!(matches!(
                    trial.result,
                    Err(TrialFailure {
                        frame: None,
                        error: Error::PlaybackUnavailable {
                            profile: crate::AjocPlayback {
                                objects: 20,
                                md_compat: 7,
                                ..
                            },
                            status: PlaybackStatus::Silent,
                            ..
                        }
                    })
                ));
            }
        }
    }
    let one = meta.get(..1).unwrap();
    let old = AjocConfig {
        downmix: AjocDownmix::Static,
        ..CONFIG
    };
    assert!(matches!(
        AjocEncoder::<5>::with_options(old, one, default),
        Err(Error::PlaybackUnavailable {
            status: PlaybackStatus::Unverified,
            ..
        })
    ));
    for mode in [SelectionMode::Balanced, SelectionMode::HighestQuality] {
        let mut input: &[&[f32]] = &[&[0.1; 200]];
        let selection = select_ajoc(&mut input, one, mode, CONFIG, default, None).unwrap();
        assert_eq!(selection.ranking().len(), 3);
        assert!(selection.selected().layout.channels() <= 9);
        assert!(
            selection
                .trials()
                .iter()
                .any(|t| t.layout == AjocCoreLayout::Eleven
                    && matches!(
                        t.result,
                        Err(TrialFailure {
                            frame: None,
                            error: Error::PlaybackUnavailable {
                                status: PlaybackStatus::Silent,
                                ..
                            }
                        })
                    ))
        );
    }
}

#[test]
fn timing_preflight_agrees_with_real_frames_and_does_not_extend_the_program() {
    let mut high = fixed(0., 1., 0.);
    high.position.events.push(crate::Event {
        sample: 1,
        duration: 0,
        target: RoomPosition {
            x: 1.,
            y: 1.,
            z: 0.,
        },
    });
    let meta = [high];
    let opts = AjocOptions {
        playback: Some(crate::PlaybackTarget::Drp43Objects),
        ..Default::default()
    };
    for (n, pass) in [
        (512, false),
        (2048, false),
        (3008, false),
        (3040, true),
        (3041, false),
        (4096, true),
    ] {
        let data = vec![0.01; n];
        let mut encoder = AjocEncoder::<7>::with_options(CONFIG, &meta, opts).unwrap();
        let checked = encoder.check_program_length(n as u64);
        let mut frames = encoder.push(&[&data]).unwrap();
        let actual = encoder.finish_into(&mut frames);
        assert_eq!(checked, actual.as_ref().map(|_| ()).map_err(|&e| e));
        assert_eq!(actual.is_ok(), pass);
        if let Ok(report) = actual {
            assert_eq!(report.iframes.get(1), Some(&2));
            assert_eq!(report.input_samples, n as u64);
        }
        let mut source: &[&[f32]] = &[&data];
        let balanced = select_ajoc(
            &mut source,
            &meta,
            SelectionMode::Balanced,
            CONFIG,
            opts,
            None,
        );
        if pass {
            assert!(balanced.is_ok());
        } else {
            let Err(SelectionError::NoCandidate(trials)) = balanced else {
                panic!("不应通过不能按目标时序播放的候选")
            };
            assert_eq!(trials.len(), 4);
            assert!(
                trials
                    .iter()
                    .all(|t| matches!(t.result, Err(TrialFailure { frame: None, .. })))
            );
        }
    }
}
