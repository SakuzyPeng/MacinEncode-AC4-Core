//! 同位置、跳变、相消、片尾以及实际参数窗的路由历史。
use super::*;
use crate::ajoc_encoder::routing::Router;

fn centre() -> ObjectMetadata {
    fixed(
        RoomPosition {
            x: 0.0,
            y: 1.0,
            z: 0.0,
        },
        0.0,
    )
}

fn pair() -> AjocConfig {
    AjocConfig {
        downmix: AjocDownmix::Dynamic,
        parameters: AjocParameterCoding {
            bands: AjocBands::new(7).unwrap().into(),
            sparse: true,
            ..AjocParameterCoding::DENSE
        },
        ..CONFIG
    }
}

fn tone(hz: f64, length: usize) -> Vec<f32> {
    (0..length)
        .map(|i| (0.025 * libm::sin(core::f64::consts::TAU * hz * i as f64 / 48000.0)) as f32)
        .collect()
}

fn stream<const N: usize>(
    mode: AjocRouting,
    config: AjocConfig,
    objects: &[ObjectMetadata],
    voices: &[Vec<f32>],
    part: usize,
) -> (Vec<Vec<u8>>, AjocRecord<N>, Option<RoutingReport>) {
    let mut encoder = AjocEncoder::<N>::with_routing(config, objects, mode).unwrap();
    let mut frames = Vec::new();
    let length = voices.first().unwrap().len();
    for start in (0..length).step_by(part) {
        let slices: Vec<_> = voices
            .iter()
            .map(|v| {
                v.get(start..length.min(start.saturating_add(part)))
                    .unwrap()
            })
            .collect();
        frames.extend(encoder.push(&slices).unwrap());
    }
    let (r, stats) = encoder.finish_with_routing(&mut frames).unwrap();
    (frames, r, stats)
}

#[test]
fn same_position_requires_overlap_and_independent_input() {
    let objects = [centre(), centre()];
    assert!(matches!(
        FiveChannelAjocEncoder::with_routing(CONFIG, &objects, AjocRouting::Adaptive),
        Err(Error::AdaptiveRoutingNeedsDynamicCore)
    ));
    let a = tone(1500.0, 7169);
    for b in [
        a.clone(),
        a.iter().map(|x| -*x).collect(),
        vec![0.0; 7169],
        tone(18000.0, 7169),
    ] {
        let input = [a.clone(), b];
        let adaptive = stream::<5>(AjocRouting::Adaptive, pair(), &objects, &input, 480);
        let fixed = stream::<5>(AjocRouting::Fixed, pair(), &objects, &input, 7169);
        assert_eq!(adaptive.0, fixed.0);
        assert_eq!(adaptive.2, Some(RoutingReport::default()));
        assert!(fixed.2.is_none());
    }
}

#[test]
fn overlap_assignment_survives_chunking_and_preserves_frame_schedule() {
    let config = AjocConfig {
        parameters: AjocParameterCoding {
            smoothing: 7,
            decorrelators: 1,
            data_points: AjocDataPoints::Two,
            ..pair().parameters
        },
        dependency: FrameDependency {
            iframe_interval: NonZeroU32::new(4).unwrap(),
            time_differential: true,
            oamd_reuse: true,
        },
        ..pair()
    };
    let mut b = tone(1687.5, 11513);
    b.get_mut(..2048).unwrap().fill(0.0);
    let inputs = [tone(1500.0, 11513), b];
    let objects = [centre(), centre()];
    let adaptive = stream::<7>(AjocRouting::Adaptive, config, &objects, &inputs, 2048);
    assert_eq!(
        adaptive,
        stream::<7>(AjocRouting::Adaptive, config, &objects, &inputs, 319)
    );
    let before = stream::<7>(AjocRouting::Fixed, config, &objects, &inputs, 10000);
    assert_ne!(before.0, adaptive.0);
    assert_eq!(before.1.iframes, adaptive.1.iframes);
    let report = adaptive.2.unwrap();
    assert!(
        report.object_blocks >= 2 && report.peak_shift <= 0.01032 && report.peak_leakage <= 0.02064
    );
    assert_eq!(adaptive.1.smoothed_bands.get(1), Some(&0));
}

#[test]
fn route_changes_respect_qmf_support_and_return_before_position_change() {
    let mut moved = centre();
    moved.position.events.push(Event {
        sample: 8192,
        duration: 0,
        target: RoomPosition {
            x: -1.0,
            y: 1.0,
            z: 0.0,
        },
    });
    let schedule = ObjectSchedule::new(&[moved, centre()], GainRamps::Reject).unwrap();
    let mut signals = [Signal::new(), Signal::new()];
    for (s, hz) in signals.iter_mut().zip([1500.0, 1687.5]) {
        for (dst, src) in s.current.iter_mut().zip(tone(hz, 2048)) {
            *dst = f64::from(src);
        }
    }
    let mdct = LongFrameMdct::new();
    let mut router = Router::<5>::new(2, RateControl::Fixed);
    for block in 0_i64..=4 {
        let start = block * 2048;
        router
            .assign(
                &schedule,
                &signals,
                start,
                &mdct,
                AjocBands::new(7).unwrap(),
            )
            .unwrap();
        let mut first = [false; 5];
        let mut prior = [false; 5];
        router.include(0, start, start + 2047, &mut first);
        router.include(0, start - 1, start - 1, &mut prior);
        assert_eq!(first.into_iter().any(|x| x), block < 4);
        assert_eq!(prior.into_iter().any(|x| x), block > 0);
        for i in [0, 511, 1023, 2047] {
            let mut gains = if block == 4 {
                [1.0, 0.0, 0.0, 0.0, 0.0]
            } else {
                [0.0, 0.0, 1.0, 0.0, 0.0]
            };
            router.distribute(0, i, &mut gains);
            assert!((gains.iter().map(|x| x * x).sum::<f64>() - 1.0).abs() < 1e-12);
            if block == 4 {
                assert_eq!(gains, [1.0, 0.0, 0.0, 0.0, 0.0]);
            }
        }
    }
}

#[test]
fn dense_low_rate_input_does_not_pay_for_extra_spectra() {
    let config = AjocConfig {
        rate: RateControl::Constant(ConstantBitRate::new(128_000).unwrap()),
        ..pair()
    };
    let a = pcm(8192, 1, 0.0);
    let b = pcm(8192, 314159, 0.0)
        .into_iter()
        .map(|x| x * 0.25)
        .collect();
    let objects = [centre(), centre()];
    let sources = [a, b];
    let before = stream::<5>(AjocRouting::Fixed, config, &objects, &sources, 2048);
    let after = stream::<5>(AjocRouting::Adaptive, config, &objects, &sources, 333);
    assert_eq!(after.2, Some(RoutingReport::default()));
    assert_eq!(before.0, after.0);
}

#[test]
fn muted_samples_before_an_event_cannot_drive_the_router() {
    let mut rising = centre();
    rising.gain_db.initial = f64::NEG_INFINITY;
    rising.gain_db.events.push(Event {
        sample: 4096,
        duration: 0,
        target: 0.0,
    });
    let a = tone(1500.0, 8192);
    let b = tone(1687.5, 8192);
    let mut silence = b.clone();
    silence.get_mut(..4096).unwrap().fill(0.0);
    let objects = [centre(), rising];
    let with_signal = stream::<5>(
        AjocRouting::Adaptive,
        pair(),
        &objects,
        &[a.clone(), b],
        1024,
    );
    let with_zero = stream::<5>(AjocRouting::Adaptive, pair(), &objects, &[a, silence], 157);
    assert_eq!(with_signal, with_zero);
    assert_eq!(with_signal.2.unwrap().blocks, 2);
}
