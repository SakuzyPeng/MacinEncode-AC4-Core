use super::*;

const DYNAMIC: AjocConfig = AjocConfig {
    downmix: AjocDownmix::Dynamic,
    ..CONFIG
};

fn score<const N: usize>(
    config: AjocConfig,
    meta: &[ObjectMetadata],
    voices: &[Vec<f32>],
    chunk: usize,
) -> (Vec<Vec<u8>>, QualityEstimate) {
    let mut encoder = AjocEncoder::<N>::with_options(
        config,
        meta,
        AjocOptions {
            routing: AjocRouting::Fixed,
            estimate_quality: true,
            ..Default::default()
        },
    )
    .unwrap();
    let length = voices.first().unwrap().len();
    let mut frames = Vec::new();
    for at in (0..length).step_by(chunk) {
        let slices: Vec<_> = voices
            .iter()
            .map(|v| v.get(at..length.min(at.saturating_add(chunk))).unwrap())
            .collect();
        frames.extend(encoder.push(&slices).unwrap());
    }
    let (record, report) = encoder.finish_analyzed(&mut frames).unwrap();
    let estimate = report.quality.unwrap();
    assert_eq!(estimate.samples, record.input_samples);
    (frames, estimate)
}

#[test]
fn reference_delay_and_tail_use_every_input_sample() {
    let meta = [fixed(
        RoomPosition {
            x: 0.,
            y: 1.,
            z: 0.,
        },
        0.0,
    )];
    for n in [1, 735, 736, 737, 2047, 2048, 2049, 2783, 2784, 2785] {
        let mut pulse = vec![0_f32; n];
        *pulse.last_mut().unwrap() = 0.125;
        let input = [pulse];
        let (frames, quality) = score::<5>(DYNAMIC, &meta, &input, 129);
        assert_eq!(quality.samples, n as u64);
        assert!(quality.mean_snr_db.unwrap() > 20.0, "{n}: {quality:?}");
        assert_eq!(quality.minimum_snr_db, quality.mean_snr_db);
        assert_eq!(frames, encode_with(DYNAMIC, &meta, &input, 1024).0);
    }
}

#[test]
fn silence_and_muting_are_distinct_from_a_lost_source() {
    let position = RoomPosition {
        x: 0.0,
        y: 1.0,
        z: 0.0,
    };
    let objects = [fixed(position, 0.0), fixed(position, f64::NEG_INFINITY)];
    let (_, quality) = score::<5>(DYNAMIC, &objects, &[vec![0.0; 2049], vec![0.01; 2049]], 512);
    assert_eq!(quality.object_snr_db, [None, None]);
    assert_eq!(quality.minimum_snr_db, None);
    assert_eq!(quality.mean_snr_db, None);
    // 完全相消时两路输入都有能量。每路误差功率等于信号功率。
    let actual = [fixed(position, 0.0), fixed(position, 0.0)];
    let (_, quality) = score::<7>(
        DYNAMIC,
        &actual,
        &[vec![0.01; 2049], vec![-0.01; 2049]],
        2048,
    );
    assert_eq!(quality.object_snr_db, [Some(0.0), Some(0.0)]);
}

#[test]
fn final_quantization_and_scoring_are_independent_of_chunks() {
    let p = RoomPosition {
        x: -1.0,
        y: 1.0,
        z: 1.0,
    };
    let meta = [fixed(p, 0.0), fixed(p, -3.0)];
    let input = [pcm(5207, 7, 750.0), pcm(5207, 2, 1600.0)];
    let config = AjocConfig {
        aspx: true,
        rate: RateControl::Constant(ConstantBitRate::new(256000).unwrap()),
        allocation: CoreAllocation::RefineWithFill,
        parameters: AjocParameterCoding {
            decorrelators: 2,
            data_points: AjocDataPoints::Two,
            bands: AjocBands::new(7).unwrap().into(),
            sparse: true,
            ..AjocParameterCoding::DENSE
        },
        ..DYNAMIC
    };
    let (frames, quality) = score::<11>(config, &meta, &input, 11);
    assert!(quality.minimum_snr_db.unwrap() <= quality.mean_snr_db.unwrap());
    assert_eq!(score::<11>(config, &meta, &input, 5207), (frames, quality));
}
