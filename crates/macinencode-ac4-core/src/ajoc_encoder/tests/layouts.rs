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
