//! 用格式库现场写入含运动对象和床声道的母带，经过实际 CLI 检查输出。
#![cfg(feature = "encoding")]
#![forbid(unsafe_code)]

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use macin_atmos::{
    Gain, MasterSpec, MasterWriter, ObjectPatch, ObjectSpec, ObjectUpdate, PcmBlock, Profile,
    TrackId,
};

const SAMPLES: usize = 8448;

fn fixture(input: &Path, profile: Profile, count: u32, lfe: bool) {
    let objects = (0..count)
        .map(|i| {
            let mut object = ObjectSpec::new(TrackId(u64::from(i) + 11), format!("source {i}"));
            object.initial.position = [
                f64::from(i % 19 % 5) * 0.4 - 0.8,
                f64::from((i % 19) / 5) * 0.5 - 0.75,
                0.35,
            ];
            object
        })
        .collect();
    let spec = MasterSpec {
        profile,
        objects,
        ..MasterSpec::default()
    };
    let mut writer = MasterWriter::create(input, spec).unwrap();
    writer
        .schedule_updates(&[ObjectUpdate {
            track: TrackId(11),
            sample: 905,
            ramp_samples: Some(1728),
            patch: ObjectPatch {
                position: Some([-0.7, -0.65, 0.4]),
                gain: Some(Gain::Linear(0.25)),
                ..ObjectPatch::default()
            },
        }])
        .unwrap();
    let mut pcm = Vec::new();
    for i in 0..SAMPLES {
        let t = std::f64::consts::TAU * i as f64 / 48000.0;
        // 一个非静音全带床声道和可选的低频声道。
        let bass = if lfe {
            0.075 * libm::sin(t * 60.0)
        } else {
            0.0
        };
        pcm.extend([
            0.02 * libm::sin(t * 440.0) as f32,
            0.,
            0.,
            bass as f32,
            0.,
            0.,
            0.,
            0.,
            0.,
            0.,
        ]);
        for j in 0..count {
            pcm.push((0.015 * libm::sin(t * (280. + 37. * f64::from(j)))) as f32);
        }
    }
    writer
        .write_block(PcmBlock::F32Interleaved(&pcm), &[])
        .unwrap();
    writer.finish().unwrap();
}

fn encode(input: &Path, output: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_macinencode"))
        .arg(input)
        .args(args)
        .arg("-o")
        .arg(output)
        .output()
        .unwrap()
}

fn success(result: Output) -> String {
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    String::from_utf8(result.stdout).unwrap()
}

#[test]
fn clusters_bed_and_objects_at_both_budgets_and_keeps_lfe() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("运动 场景.adm.wav");
    fixture(&input, Profile::Standard, 31, true);
    let before = fs::read(&input).unwrap();
    let rejected = dir.path().join("too-small.m4a");
    let result = encode(&input, &rejected, &["--level", "4", "--bitrate", "1"]);
    assert!(!result.status.success() && !rejected.exists());
    let file = dir.path().join("out.m4a");
    let cmd = ["--level", "4", "--bitrate", "1500"];
    let summary = success(encode(&input, &file, &cmd));
    assert!(
        summary.contains("20 A-JOC objects") && summary.contains("with an LFE"),
        "{summary}"
    );
    assert!(summary.contains("8448 samples") && summary.contains("ac-4.02.01.07"));
    let bytes = fs::read(&file).unwrap();
    assert_eq!(bytes.get(4..8), Some(b"ftyp".as_slice()));
    assert!(bytes.windows(4).any(|w| w == b"dac4"));
    assert!(!encode(&input, &file, &cmd).status.success());
    assert_eq!(fs::read(&file).unwrap(), bytes);
    assert_eq!(fs::read(&input).unwrap(), before);
    let sync = dir.path().join("small.ac4");
    let summary = success(encode(
        &input,
        &sync,
        &["--level", "3", "--aspx", "--bitrate", "768"],
    ));
    // 全局规划会合并空槽位，预算只限定上限。
    let objects = summary
        .split_once(" A-JOC objects")
        .unwrap()
        .0
        .split_whitespace()
        .next_back()
        .unwrap()
        .parse::<usize>()
        .unwrap();
    assert!(
        (1..=15).contains(&objects) && summary.contains("with A-SPX and an LFE"),
        "{summary}"
    );
    assert!(fs::read(sync).unwrap().starts_with(&[0xac, 0x41]));
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 3);
}

#[test]
fn rf64_preserves_small_scenes_and_silent_lfe_is_omitted() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("master.wav");
    fixture(&input, Profile::Logic, 1, false);
    let file = dir.path().join("test.mp4");
    let summary = success(encode(
        &input,
        &file,
        &["--core-channels", "balanced", "--bitrate", "512"],
    ));
    assert!(
        summary.contains("2 A-JOC objects") && !summary.contains("an LFE"),
        "{summary}"
    );
    let other = dir.path().join("test.m4a");
    let summary = success(encode(
        &input,
        &other,
        &["--level", "4", "--md-compat", "4"],
    ));
    assert!(summary.contains("ac-4.02.01.04"), "{summary}");
}

#[test]
fn bad_parameters_and_invalid_masters_leave_no_output() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("broken.wav");
    fs::write(&input, b"RIFF").unwrap();
    let file = dir.path().join("out.m4a");
    for (flags, why) in [
        (&["--level", "2"][..], "--level"),
        (&["--bitrate", "1501"][..], "1500"),
        (&[][..], "broken.wav"),
    ] {
        let result = encode(&input, &file, flags);
        assert!(!result.status.success());
        let error = String::from_utf8_lossy(&result.stderr);
        assert!(error.contains(why), "{error}");
        assert!(!file.exists());
    }
}
