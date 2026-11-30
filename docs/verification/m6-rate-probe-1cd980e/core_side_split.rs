// ADR-0011 的计量探针，由 probe.py measure 在 1cd980e 的临时源码副本中运行。
// 用 m3_encode 的场景、WAV 读取器打开 prepare 写出的输入。measure.patch 只在该副本中生效。

fn probe_scene(name: &str) -> (Vec<ObjectMetadata>, Vec<Vec<f32>>) {
    use crate::m6_scene::{ObjectInputs, parse_scene};

    let directory = std::path::PathBuf::from(std::env::var_os("M6_INPUTS").unwrap());
    let path = directory.join(format!("{name}.txt"));
    let scene = parse_scene(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let objects = scene.metadata();
    let mut inputs = vec![Vec::new(); objects.len() + usize::from(scene.lfe.is_some())];
    ObjectInputs::open(&path, &scene)
        .unwrap()
        .stream(|block| {
            for (samples, piece) in inputs.iter_mut().zip(block) {
                samples.extend_from_slice(piece);
            }
            Ok(())
        })
        .unwrap();
    (objects, inputs)
}

#[test]
fn m6_probe_core_side_split() {
    let (anchor_objects, anchor_inputs) = anchors();
    let mut event_objects: Vec<_> = anchor_objects.iter().cycle().take(15).cloned().collect();
    let jump = |sample, x| Event {
        sample,
        duration: 0,
        target: RoomPosition { x, ..LEFT_FRONT },
    };
    event_objects[0].position.events = vec![jump(2081, 1.0), jump(8193, -1.0)];
    let event_inputs: Vec<_> = anchor_inputs.iter().cycle().take(15).cloned().collect();
    let zero = [0; AJOC_CORE_CHANNELS].map(|_| LongFrameSpectrum::zero(160));
    for (name, (objects, mut inputs)) in [
        ("anchors", (anchor_objects, anchor_inputs)),
        ("event15", (event_objects, event_inputs)),
        ("noise5", probe_scene("noise5")),
        ("noise15", probe_scene("noise15")),
    ] {
        for input in &mut inputs {
            input.truncate(48_000);
        }
        let parts = expected_parts(&objects, &inputs, PARAMETER_WINDOW_OFFSET);
        let mut counter = SequenceCounter::FIRST;
        let mut core_sizes = Vec::new();
        let mut side_sizes = Vec::new();
        for (k, (spectra, dry, oamd)) in parts.iter().enumerate() {
            let length = |core| {
                write_ajoc_frame(counter, AjocDownmix::Dynamic, core, dry, oamd, 16_384)
                    .unwrap_or_else(|err| panic!("{name} 第 {k} 帧：{err}"))
                    .len()
            };
            let side = length(&zero);
            let full = length(spectra);
            core_sizes.push(full.checked_sub(side).unwrap());
            side_sizes.push(side);
            counter = counter.next();
        }
        let mean = |sizes: &[usize]| {
            sizes.iter().sum::<usize>() as f64 * 187.5 / 1000.0 / sizes.len() as f64
        };
        println!(
            "SPLIT {name} {} frames: core {:.1} kbps / {} B, side {:.1} kbps / {} B",
            parts.len(),
            mean(&core_sizes),
            core_sizes.iter().max().unwrap(),
            mean(&side_sizes),
            side_sizes.iter().max().unwrap(),
        );
        println!("CORE {name} {core_sizes:?}\nSIDE {name} {side_sizes:?}");
    }
}

/// 用固定的可行 Δ 运行流式编码器，生成独立解码用的 AC41 对照。
fn probe_cbr_stream(name: &str, scene: &str, aspx: bool, lfe: bool, delta: u8, rate: usize) {
    let (objects, inputs) = probe_scene(scene);
    crate::PROBE_CBR_TOC.set(true);
    crate::PROBE_DELTA.set(delta);
    let frames = dynamic_frames(aspx, lfe, &objects, &inputs);
    assert_eq!(frames.len(), 98);
    let mut bytes = Vec::new();
    let mut sizes = Vec::new();
    for (k, mut raw) in frames.into_iter().enumerate() {
        let budget = 2 * (k + 1) * rate / 375 - 2 * k * rate / 375;
        assert!(raw.len() <= budget, "{name} 第 {k} 帧超限");
        sizes.push(raw.len());
        raw.resize(budget, 0);
        bytes.extend(crate::write_sync_frame(&raw).unwrap());
    }
    let out = std::path::PathBuf::from(std::env::var_os("M6_OUTPUT").unwrap());
    std::fs::write(out.join(format!("{name}.ac4")), bytes).unwrap();
    println!(
        "CBR {name} max {} B, unpadded {sizes:?}",
        sizes.iter().max().unwrap()
    );
}

#[test]
fn m6_probe_cbr_streams() {
    probe_cbr_stream("noise15-128-simple", "noise15", false, false, 36, 128_000);
    probe_cbr_stream("noise15-128-aspx", "noise15", true, false, 36, 128_000);
    probe_cbr_stream("noise5-lfe-768-aspx", "noise5-lfe", true, true, 20, 768_000);
}

#[test]
fn m6_probe_first_frame_budget() {
    use sha2::{Digest, Sha256};

    let (objects, inputs) = probe_scene("noise15");
    let crop: Vec<_> = inputs
        .iter()
        .map(|s| s[6979..6979 + 2048].to_vec())
        .collect();
    crate::PROBE_CBR_TOC.set(true);
    let mut min_bytes = usize::MAX;
    let mut first_fit = None;
    for delta in 0..=u8::MAX {
        crate::PROBE_DELTA.set(delta);
        let parts = expected_parts(&objects, &crop, PARAMETER_WINDOW_OFFSET);
        let (spectra, dry, oamd) = &parts[0];
        let raw = write_ajoc_frame(
            SequenceCounter::FIRST,
            AjocDownmix::Dynamic,
            spectra,
            dry,
            oamd,
            16_384,
        )
        .unwrap();
        min_bytes = min_bytes.min(raw.len());
        if raw.len() <= 604 && first_fit.is_none() {
            let mut digest = Sha256::new();
            for row in dry {
                for channel in row {
                    digest.update(channel);
                }
            }
            let dry_sha256 = format!("{:x}", digest.finalize());
            assert_eq!(
                dry_sha256,
                "80fccb810daf66da7db6e94845fd5402d113358af8d1cbb19f4d3e2cbb29c7de"
            );
            let streamed = dynamic_frames(false, false, &objects, &crop);
            assert_eq!(streamed.first(), Some(&raw));
            first_fit = Some(delta);
            println!(
                "CROP first fit {delta}, {} B, dry SHA-256 {dry_sha256}",
                raw.len()
            );
        }
        if delta == 41 {
            assert_eq!(raw.len(), 604);
        }
        if delta == 64 {
            for spectrum in spectra {
                assert_eq!(
                    spectrum,
                    &LongFrameSpectrum::zero(spectrum.reference_scale_factor())
                );
            }
            assert_eq!(raw.len(), 606);
        }
    }
    assert_eq!(first_fit, Some(41));
    assert_eq!(min_bytes, 604);
    println!("CROP minimum {min_bytes} B across all 256 offsets");
}

#[test]
fn m6_probe_silent_channels_at_255() {
    let (objects, inputs) = probe_scene("noise5");
    let config = M3Config {
        downmix: AjocDownmix::Dynamic,
        scale_factor: 255,
        ..CONFIG
    };
    let first_block = [inputs[0][..2048].to_vec()];
    crate::PROBE_CBR_TOC.set(true);
    let mut lengths = Vec::new();
    for delta in [0, 36] {
        crate::PROBE_DELTA.set(delta);
        let frames = encode_with(config, &objects[..1], &first_block, 2048).0;
        lengths.push(frames[0].len());
    }
    assert!(lengths[0] > 682 && lengths[1] <= 682);
    println!("CAP255 first frame at delta 0 and 36: {lengths:?} B");
}
