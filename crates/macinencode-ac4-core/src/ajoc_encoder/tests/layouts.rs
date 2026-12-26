//! M9 的逐路数 PCM 输入、帧排布、分块及封装测试。独立音质对照在 docs/verification/m9。

use super::*;

const DYNAMIC: M3Config = M3Config {
    downmix: AjocDownmix::Dynamic,
    ..CONFIG
};

#[test]
fn reject_unsupported_width_and_static_layout_before_push() {
    let objects = [fixed(
        RoomPosition {
            x: 0.0,
            y: 1.0,
            z: 0.0,
        },
        0.0,
    )];
    assert!(matches!(
        AjocEncoder::<6>::new(DYNAMIC, &objects),
        Err(Error::UnsupportedAjocCoreChannels { channels: 6 })
    ));
    assert!(matches!(
        AjocEncoder::<7>::new(CONFIG, &objects),
        Err(Error::UnsupportedAjocCoreChannels { channels: 7 })
    ));
    let low = M3Config {
        md_compat: MdCompat::Level(3),
        ..DYNAMIC
    };
    assert!(matches!(
        AjocEncoder::<11>::new(low, &objects),
        Err(Error::UnsupportedMdCompat {
            objects: 1,
            minimum: 7,
            md_compat: 3
        })
    ));
    let auto = M3Config {
        parameters: AjocParameterCoding {
            bands: AjocBandSelection::Automatic,
            ..AjocParameterCoding::DENSE
        },
        rate: RateControl::Constant(ConstantBitRate::new(128_000).unwrap()),
        ..DYNAMIC
    };
    assert_eq!(
        written_bands_for(&auto, 15, AjocCoreLayout::Five)
            .unwrap()
            .count(),
        7
    );
    for layout in [
        AjocCoreLayout::Seven,
        AjocCoreLayout::Nine,
        AjocCoreLayout::Eleven,
    ] {
        assert_eq!(
            written_bands_for(&auto, 15, layout).unwrap(),
            AjocBands::FULL
        );
    }
}

fn compare<const N: usize>(md: u8) {
    let mut voice = fixed(
        RoomPosition {
            x: -1.0,
            y: 1.0,
            z: 1.0,
        },
        0.0,
    );
    voice.position.events.push(Event {
        sample: 2049,
        duration: 0,
        target: RoomPosition {
            x: 1.0,
            y: -1.0,
            z: 0.0,
        },
    });
    let objects = [voice];
    let input = pcm(5123, 144, 3375.0);
    let encode = |size| {
        let mut encoder = AjocEncoder::<N>::new(DYNAMIC, &objects).unwrap();
        let mut frames = Vec::new();
        for part in input.chunks(size) {
            frames.extend(encoder.push(&[part]).unwrap());
        }
        let record = encoder.finish_into(&mut frames).unwrap();
        (frames, record)
    };
    let (frames, record) = encode(5123);
    assert_eq!(record.md_compat, md);
    let layout = AjocCoreLayout::new(N).unwrap();
    let mut dependent = false;
    for (index, raw) in frames.iter().enumerate() {
        let info = ajoc_sample_info(raw).unwrap();
        assert_eq!(info.core_layout, layout);
        assert_eq!(info.md_compat, md);
        assert_eq!(info.independent, record.iframes.contains(&(index as u64)));
        dependent |= !info.independent;
    }
    assert!(dependent, "非帧首更新需要前值");
    let edit = crate::EditWindow {
        delay: record.delay,
        samples: record.input_samples,
    };
    let mp4 =
        crate::write_dynamic_ajoc_mp4(&frames, edit, layout, 1, false, RateControl::Fixed).unwrap();
    for size in [1, 480, 2048] {
        let (other, report) = encode(size);
        assert_eq!(frames, other);
        assert_eq!(record, report);
        let actual =
            crate::write_dynamic_ajoc_mp4(&other, edit, layout, 1, false, RateControl::Fixed)
                .unwrap();
        assert_eq!(mp4, actual);
    }
}

#[test]
fn new_layouts_preserve_subframe_events_across_push_boundaries() {
    compare::<7>(2);
    compare::<9>(3);
    compare::<11>(7);
}

/// 同位置的静音对象输入从数字零换成与有声源完全相关的 PCM，不能改变码字和预算。
#[test]
fn silent_essence_does_not_spend_bits_in_the_extended_core() {
    fn check<const N: usize>() {
        let p = RoomPosition {
            x: 0.0,
            y: 1.0,
            z: 0.0,
        };
        let objects = [fixed(p, 0.0), fixed(p, f64::NEG_INFINITY)];
        let input = pcm(4801, 7, 750.0);
        let config = M3Config {
            parameters: AjocParameterCoding {
                sparse: true,
                absent_objects: true,
                decorrelators: 1,
                smoothing: 3,
                ..AjocParameterCoding::DENSE
            },
            rate: RateControl::Constant(ConstantBitRate::new(768_000).unwrap()),
            ..DYNAMIC
        };
        let run = |second: &[f32]| {
            let mut encoder = AjocEncoder::<N>::new(config, &objects).unwrap();
            let mut frames = encoder.push(&[&input, second]).unwrap();
            let report = encoder.finish_into(&mut frames).unwrap();
            (frames, report)
        };
        assert_eq!(run(&input), run(&vec![0.0; input.len()]));
    }
    check::<7>();
    check::<9>();
    check::<11>();
}

#[test]
fn spectral_lower_bound_never_hides_the_minimum_rejected_size() {
    let (moments, routes) = silent_moments();
    let core = synthetic_core([[0.0; LONG_BLOCK_LINES]; 5], [252; 5]);
    assert!(
        core.candidate_with_limit([0; 5], &moments, &routes, 79)
            .unwrap()
            .is_none()
    );
    assert!(
        core.candidate_with_limit([0; 5], &moments, &routes, 80)
            .unwrap()
            .is_some()
    );
    let mut tried = Vec::new();
    // 五路谱本身已需 10 字节。无解时仍核对所有偏移，最小长度未必出现在最后。
    let rejected = core.constant_rate(
        TrialBudget::encoded(9),
        42,
        CoreAllocation::Uniform,
        &moments,
        &routes,
        |candidate| {
            let sf = candidate.spectra.first().unwrap().reference_scale_factor();
            tried.push(sf);
            Ok(vec![0; if sf == 253 { 20 } else { 22 }])
        },
    );
    assert!(matches!(
        rejected,
        Err(Error::ConstantRateBudgetExceeded {
            frame: 42,
            budget_bytes: 9,
            required_bytes: 20
        })
    ));
    tried.sort_unstable();
    assert_eq!(tried, [252, 253, 254, 255]);
}
