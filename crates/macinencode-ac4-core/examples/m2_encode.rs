//! 按场景文件把 1 或 2 路 48 kHz 单声道 WAV 编成 M2 直接编码对象码流，写出同步帧和 MP4 两种封装（ADR-0004）。
//! 需要开启 `spec-tables`。
//!
//! ```bash
//! MACINENCODE_SPEC_TABLES=<码表目录> cargo run --locked --features spec-tables --example m2_encode -- SCENE.txt OUT_DIR [SCALE_FACTOR]
//! ```
//!
//! 在 `OUT_DIR` 下写出与场景文件同名的 `.ac4`（同步帧）和 `.mp4`，已存在的文件不会被覆盖。
//! 对象本体按块自适应比例因子量化，`SCALE_FACTOR` 为上限，缺省为 160。各 WAV 须为单声道 48 kHz、采样数相同。
//!
//! 场景文件每行一条指令，`#` 之后为注释：
//!
//! ```text
//! ramps r                         # 可选，放在首个对象之前：reject（缺省）、r 或 r+1
//! object left.wav                 # 新对象，路径相对场景文件所在目录
//! position -1 1 0                 # 初值，输入房间坐标 X 右、Y 前、Z 上，可写分数 a/b
//! gain 0                          # 初值，dB，-inf 为静音；缺省 0
//! event 18944 0 position 1 1 0    # 事件：起点、时长（采样）、属性和目标
//! event 19999 512 gain -inf
//! ```
//!
//! `ramps r` 按 ICLForge 实测的约定写增益渐变（`R = d`），`ramps r+1` 按 TS 103 448 伪代码 19 写（`R = d − 1`），
//! 缺省只接受增益跳变。位置只接受跳变。编码前检查全部元数据，无法表达时报告对象序号、事件采样和原因。

use std::ffi::OsString;
use std::fs::File;
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use macinencode_ac4_core::scene::{Event, Timeline};
use macinencode_ac4_core::{
    EditWindow, Error, GainRamps, M2Config, M2Encoder, ObjectMetadata, RoomPosition,
    write_object_mp4, write_sync_frame,
};

#[path = "support/outputs.rs"]
mod outputs;
#[path = "support/wav.rs"]
mod wav;

use wav::{Wav, skip};

const USAGE: &str = "usage: m2_encode SCENE.txt OUT_DIR [SCALE_FACTOR]";

/// 含 TOC 的整帧字节上限，与 `m1_encode` 相同。写帧器另按 ADR-0004 限制全部子流的总长度。
const FRAME_LIMIT_BYTES: usize = 16_384;

/// 每次从每个 WAV 读取的采样数。
const READ_SAMPLES: usize = 8192;

/// M2 的 MIME codecs 参数：码流版本 2、presentation 版本 1、`md_compat = 1`（`TS103190-2:v1.3.1:E.13`）。
const CODECS: &str = "ac-4.02.01.01";

fn main() -> ExitCode {
    match run(std::env::args_os().skip(1)) {
        Ok(summary) => {
            println!("{summary}");
            ExitCode::SUCCESS
        }
        Err(message) => {
            eprintln!("{message}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: impl Iterator<Item = OsString>) -> Result<String, String> {
    let mut args = args.peekable();
    let scene_path = PathBuf::from(args.next().ok_or(USAGE)?);
    let out_dir = PathBuf::from(args.next().ok_or(USAGE)?);
    let scale_factor = match args.next() {
        Some(text) => text
            .to_str()
            .and_then(|text| text.parse::<u8>().ok())
            .ok_or("SCALE_FACTOR must be an integer in 0..=255")?,
        None => 160,
    };
    if args.next().is_some() {
        return Err(USAGE.to_owned());
    }
    let stem = scene_path
        .file_stem()
        .ok_or_else(|| format!("{}: no file name", scene_path.display()))?;
    let text = std::fs::read_to_string(&scene_path)
        .map_err(|e| format!("{}: {e}", scene_path.display()))?;
    let scene = parse_scene(&text).map_err(|e| format!("{}: {e}", scene_path.display()))?;
    let base = scene_path.parent().unwrap_or_else(|| Path::new("."));

    let mut inputs = Vec::with_capacity(scene.objects.len());
    for (index, object) in scene.objects.iter().enumerate() {
        let path = base.join(&object.path);
        let file = File::open(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let metadata = file
            .metadata()
            .map_err(|e| format!("{}: {e}", path.display()))?;
        let mut reader = BufReader::new(file);
        let wav = read_header(&mut reader, metadata.is_file().then_some(metadata.len()))
            .map_err(|e| format!("{}: {e}", path.display()))?;
        if let Some((first, _, _)) = inputs.first()
            && samples_of(first) != samples_of(&wav)
        {
            return Err(format!(
                "object {index} ({}) has {} samples, object 0 has {}",
                path.display(),
                samples_of(&wav),
                samples_of(first)
            ));
        }
        inputs.push((wav, reader, path));
    }

    let metadata: Vec<ObjectMetadata> = scene.objects.iter().map(|o| o.metadata.clone()).collect();
    let config = M2Config {
        scale_factor,
        frame_limit_bytes: FRAME_LIMIT_BYTES,
        gain_ramps: scene.ramps,
    };
    let mut encoder = M2Encoder::new(config, &metadata).map_err(|e| e.to_string())?;
    let total = inputs.first().map_or(0, |(wav, _, _)| samples_of(wav));
    encoder
        .check_events_within(total)
        .map_err(|e| e.to_string())?;
    let mut raw_frames = Vec::new();
    let mut done = 0_u64;
    while done < total {
        let take = usize::try_from(total.saturating_sub(done))
            .map_or(READ_SAMPLES, |left| left.min(READ_SAMPLES));
        let mut pieces = Vec::with_capacity(inputs.len());
        for (wav, reader, path) in &mut inputs {
            let mut chunk = vec![0_u8; take.saturating_mul(wav.encoding.bytes())];
            reader
                .read_exact(&mut chunk)
                .map_err(|e| format!("{}: data chunk: {e}", path.display()))?;
            pieces.push(wav.encoding.decode(&chunk, |sample| sample as f32));
        }
        let slices: Vec<&[f32]> = pieces.iter().map(Vec::as_slice).collect();
        raw_frames.extend(
            encoder
                .push(&slices)
                .map_err(|e| frame_error(e, encoder.frames_written()))?,
        );
        done = done.saturating_add(u64::try_from(take).unwrap_or(u64::MAX));
    }
    for (wav, reader, path) in &mut inputs {
        skip(reader, wav.data_bytes % 2)
            .map_err(|e| format!("{}: data padding: {e}", path.display()))?;
    }
    let record = encoder
        .finish_into(&mut raw_frames)
        .map_err(|e| frame_error(e, raw_frames.len()))?;
    if record.input_samples == 0 {
        return Err(format!("{}: no samples to encode", scene_path.display()));
    }

    let mut sync = Vec::new();
    for raw in &raw_frames {
        sync.extend(write_sync_frame(raw).map_err(|e| e.to_string())?);
    }
    let edit = EditWindow {
        delay: record.delay,
        samples: record.input_samples,
    };
    let mp4 = write_object_mp4(&raw_frames, edit, metadata.len()).map_err(|e| e.to_string())?;
    let sync_path = with_suffix(&out_dir, stem, ".ac4");
    let mp4_path = with_suffix(&out_dir, stem, ".mp4");
    outputs::write_new_files(&[(sync_path.clone(), &sync), (mp4_path.clone(), &mp4)])?;
    Ok(format!(
        "wrote {} frames of {} objects for {} samples (D = {}, frame origin {}, first window at {}, \
         block-adaptive scale factor ceiling {scale_factor}, codecs {CODECS}): {} ({} bytes), {} ({} bytes)",
        record.frames,
        metadata.len(),
        record.input_samples,
        record.delay,
        record.frame_origin,
        record.first_window_start,
        sync_path.display(),
        sync.len(),
        mp4_path.display(),
        mp4.len()
    ))
}

/// 写帧失败时标出帧号。元数据错误已给出对象序号和事件采样，不加帧号。
fn frame_error(error: Error, next_frame: impl std::fmt::Display) -> String {
    match error {
        Error::Metadata { .. } => error.to_string(),
        _ => format!("frame {next_frame}: {error}"),
    }
}

/// 一个 WAV 每声道的采样数。
fn samples_of(wav: &Wav) -> u64 {
    let bytes = u64::try_from(wav.encoding.bytes()).unwrap_or(u64::MAX);
    wav.data_bytes.checked_div(bytes).unwrap_or(0)
}

/// `out_dir/stem` 加上 `suffix`。不用 `with_extension`，以免文件名中的点被当作扩展名。
fn with_suffix(out_dir: &Path, stem: &std::ffi::OsStr, suffix: &str) -> PathBuf {
    let mut name = stem.to_os_string();
    name.push(suffix);
    out_dir.join(name)
}

/// 读到 `data` 块开头为止，要求单声道、48 kHz。对象的位置由场景给出，WAV 的声道掩码不参与编码。
fn read_header(reader: &mut impl Read, file_bytes: Option<u64>) -> Result<Wav, String> {
    let wav = wav::read_header(reader, file_bytes)?;
    if wav.channels != 1 {
        return Err(format!("expected 1 channel, found {}", wav.channels));
    }
    if wav.sample_rate != 48_000 {
        return Err(format!("expected 48000 Hz, found {} Hz", wav.sample_rate));
    }
    Ok(wav)
}

/// 解析后的场景。
#[derive(Debug, Clone, PartialEq)]
struct Scene {
    ramps: GainRamps,
    objects: Vec<SceneObject>,
}

#[derive(Debug, Clone, PartialEq)]
struct SceneObject {
    path: PathBuf,
    metadata: ObjectMetadata,
}

/// 解析场景文本，错误信息带行号。
fn parse_scene(text: &str) -> Result<Scene, String> {
    let mut ramps: Option<GainRamps> = None;
    let mut objects: Vec<(PathBuf, Option<RoomPosition>, Option<f64>, ObjectMetadata)> = Vec::new();
    for (number, line) in text.lines().enumerate() {
        let number = number.saturating_add(1);
        let content = line.split('#').next().unwrap_or("");
        let words: Vec<&str> = content.split_whitespace().collect();
        let error = |message: &str| format!("line {number}: {message}");
        let current = objects.last_mut();
        match (words.as_slice(), current) {
            ([], _) => {}
            (["ramps", mode], None) => {
                if ramps.is_some() {
                    return Err(error("ramps is given twice"));
                }
                ramps = Some(match *mode {
                    "reject" => GainRamps::Reject,
                    "r" => GainRamps::RSteps,
                    "r+1" => GainRamps::RPlusOneSteps,
                    _ => return Err(error("ramps must be reject, r or r+1")),
                });
            }
            (["ramps", ..], _) => {
                return Err(error("ramps takes one value before the first object"));
            }
            (["object", path], _) => objects.push((
                PathBuf::from(path),
                None,
                None,
                ObjectMetadata {
                    position: Timeline::fixed(RoomPosition {
                        x: 0.0,
                        y: 0.0,
                        z: 0.0,
                    }),
                    gain_db: Timeline::fixed(0.0),
                },
            )),
            (["position", x, y, z], Some((_, initial, _, _))) => {
                if initial.is_some() {
                    return Err(error("the initial position is given twice"));
                }
                *initial = Some(parse_position(x, y, z).map_err(|e| error(&e))?);
            }
            (["gain", db], Some((_, _, initial, _))) => {
                if initial.is_some() {
                    return Err(error("the initial gain is given twice"));
                }
                *initial = Some(parse_gain(db).map_err(|e| error(&e))?);
            }
            (["event", sample, duration, property, rest @ ..], Some((_, _, _, metadata))) => {
                let sample = sample
                    .parse::<u64>()
                    .map_err(|_| error("the event sample must be a non-negative integer"))?;
                let duration = duration
                    .parse::<u64>()
                    .map_err(|_| error("the event duration must be a non-negative integer"))?;
                match (*property, rest) {
                    ("position", [x, y, z]) => metadata.position.events.push(Event {
                        sample,
                        duration,
                        target: parse_position(x, y, z).map_err(|e| error(&e))?,
                    }),
                    ("gain", [db]) => metadata.gain_db.events.push(Event {
                        sample,
                        duration,
                        target: parse_gain(db).map_err(|e| error(&e))?,
                    }),
                    _ => return Err(error("an event targets `position X Y Z` or `gain DB`")),
                }
            }
            (["position" | "gain" | "event", ..], None) => {
                return Err(error("properties and events follow an object line"));
            }
            _ => return Err(error("unknown directive")),
        }
    }
    if objects.is_empty() {
        return Err("the scene has no objects".to_owned());
    }
    let objects = objects
        .into_iter()
        .enumerate()
        .map(|(index, (path, position, gain, mut metadata))| {
            metadata.position.initial =
                position.ok_or_else(|| format!("object {index} has no initial position"))?;
            metadata.gain_db.initial = gain.unwrap_or(0.0);
            Ok(SceneObject { path, metadata })
        })
        .collect::<Result<_, String>>()?;
    Ok(Scene {
        ramps: ramps.unwrap_or_default(),
        objects,
    })
}

fn parse_position(x: &str, y: &str, z: &str) -> Result<RoomPosition, String> {
    Ok(RoomPosition {
        x: parse_number(x)?,
        y: parse_number(y)?,
        z: parse_number(z)?,
    })
}

/// 十进制数或分数 `a/b`。
fn parse_number(text: &str) -> Result<f64, String> {
    let invalid = || format!("{text} is not a number or a fraction a/b");
    match text.split_once('/') {
        Some((numerator, denominator)) => {
            let numerator = numerator.parse::<f64>().map_err(|_| invalid())?;
            let denominator = denominator.parse::<f64>().map_err(|_| invalid())?;
            if denominator == 0.0 {
                return Err(invalid());
            }
            Ok(numerator / denominator)
        }
        None => text.parse::<f64>().map_err(|_| invalid()),
    }
}

/// dB 值，`-inf` 为静音。
fn parse_gain(text: &str) -> Result<f64, String> {
    if text == "-inf" {
        return Ok(f64::NEG_INFINITY);
    }
    let value = text
        .parse::<f64>()
        .map_err(|_| format!("{text} is not a gain in dB or -inf"))?;
    if value.is_finite() {
        Ok(value)
    } else {
        Err(format!("{text} is not a gain in dB or -inf"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    use wav::tests::{extensible_format, wav_file, wav_with_format};

    const SCENE: &str = "\
# 双对象
ramps r
object left.wav
position -1 1 0      # 左前
object right.wav
position 1 1 0
gain -6
event 18944 0 position -16/31 1 0
event 19999 512 gain -inf
";

    #[test]
    fn parses_objects_initial_values_and_events() {
        let scene = parse_scene(SCENE).expect("场景合法");
        assert_eq!(scene.ramps, GainRamps::RSteps);
        let [left, right] = scene.objects.as_slice() else {
            panic!("应有两个对象");
        };
        assert_eq!(left.path, Path::new("left.wav"));
        assert_eq!(left.metadata.gain_db, Timeline::fixed(0.0));
        assert_eq!(
            left.metadata.position.initial,
            RoomPosition {
                x: -1.0,
                y: 1.0,
                z: 0.0
            }
        );
        assert_eq!(right.metadata.gain_db.initial, -6.0);
        let moved = right.metadata.position.events.first().expect("位置事件");
        assert_eq!((moved.sample, moved.duration), (18_944, 0));
        assert!((moved.target.x - (-16.0 / 31.0)).abs() < 1e-15);
        assert_eq!(
            right.metadata.gain_db.events,
            [Event {
                sample: 19_999,
                duration: 512,
                target: f64::NEG_INFINITY
            }]
        );
        let metadata: Vec<_> = scene.objects.into_iter().map(|obj| obj.metadata).collect();
        macinencode_ac4_core::ObjectSchedule::new(&metadata, scene.ramps).expect("示例事件可排块");
    }

    #[test]
    fn reports_scene_errors_with_line_numbers() {
        let cases = [
            ("position 0 1 0\n", "line 1"),
            ("object a.wav\n", "no initial position"),
            ("", "no objects"),
            ("object a.wav\nposition 0 1 0\nramps r\n", "line 3"),
            ("ramps fast\n", "reject, r or r+1"),
            ("object a.wav\nposition 0 1\n", "unknown directive"),
            ("object a.wav\nposition 0 1/0 0\n", "fraction"),
            ("object a.wav\nposition 0 1 0\ngain loud\n", "-inf"),
            (
                "object a.wav\nposition 0 1 0\nevent -1 0 gain 0\n",
                "non-negative",
            ),
            (
                "object a.wav\nposition 0 1 0\nevent 0 0 size 1\n",
                "position X Y Z",
            ),
        ];
        for (text, expected) in cases {
            let message = parse_scene(text).expect_err(text);
            assert!(message.contains(expected), "{text:?}: {message}");
        }
    }

    #[test]
    fn accepts_mono_48_khz_with_any_channel_mask() {
        let read = |file: &[u8]| read_header(&mut Cursor::new(file), Some(file.len() as u64));
        assert!(read(&wav_file(1, 1, 48_000, 16, &[0; 2])).is_ok());
        let fmt = extensible_format(1, 1, 16, 16, 0x1);
        assert!(read(&wav_with_format(&fmt, &[0; 2])).is_ok());
        assert!(read(&wav_file(1, 2, 48_000, 16, &[0; 4])).is_err_and(|e| e.contains("1 channel")));
        assert!(read(&wav_file(1, 1, 44_100, 16, &[0; 2])).is_err_and(|e| e.contains("48000")));
    }

    /// 从场景文件到两种封装：每帧都是带 CRC 的同步帧，MP4 写入两个对象的样本条目。
    #[test]
    fn encodes_a_two_object_scene() {
        let dir = tempfile::tempdir().expect("临时目录");
        let samples: Vec<u8> = (0..3000_u16)
            .flat_map(|i| i16::try_from(i % 200).expect("小值").to_le_bytes())
            .collect();
        for name in ["left.wav", "right.wav"] {
            std::fs::write(dir.path().join(name), wav_file(1, 1, 48_000, 16, &samples))
                .expect("写入 WAV");
        }
        let scene = "object left.wav\nposition -1 1 0\nobject right.wav\nposition 1 1 0\n\
                     event 2048 0 gain -6\n";
        let scene_path = dir.path().join("two.txt");
        std::fs::write(&scene_path, scene).expect("写入场景");
        let args = [
            scene_path.into_os_string(),
            dir.path().as_os_str().to_owned(),
        ];
        let summary = run(args.into_iter()).expect("应能编码");
        assert!(
            summary.contains("wrote 4 frames of 2 objects for 3000 samples"),
            "{summary}"
        );
        assert!(summary.contains("frame origin -2048"), "{summary}");
        let sync = std::fs::read(dir.path().join("two.ac4")).expect("同步帧");
        assert_eq!(sync.get(..2), Some([0xAC, 0x41].as_slice()));
        let mp4 = std::fs::read(dir.path().join("two.mp4")).expect("MP4");
        assert!(mp4.windows(4).any(|w| w == b"dac4"));

        // WAV 标头已给出长度。越界事件应先于 PCM 中的 NaN 被报告。
        let bad_pcm = wav_file(3, 1, 48_000, 32, &f32::NAN.to_le_bytes());
        std::fs::write(dir.path().join("bad.wav"), bad_pcm).expect("写入 WAV");
        let late = dir.path().join("late.txt");
        std::fs::write(&late, "object bad.wav\nposition 0 1 0\nevent 1 0 gain -6\n")
            .expect("写入场景");
        let args = [late.into_os_string(), dir.path().as_os_str().to_owned()];
        let message = run(args.into_iter()).expect_err("事件在输入之外");
        assert!(message.contains("object 0 at sample 1"), "{message}");
        assert!(!dir.path().join("late.ac4").exists());

        // 采样数不同的 WAV。
        std::fs::write(
            dir.path().join("short.wav"),
            wav_file(1, 1, 48_000, 16, &[0; 20]),
        )
        .expect("写入 WAV");
        let mismatched = dir.path().join("mismatched.txt");
        std::fs::write(
            &mismatched,
            "object left.wav\nposition 0 1 0\nobject short.wav\nposition 0 1 0\n",
        )
        .expect("写入场景");
        let args = [
            mismatched.into_os_string(),
            dir.path().as_os_str().to_owned(),
        ];
        let message = run(args.into_iter()).expect_err("采样数不同");
        assert!(
            message.contains("has 10 samples, object 0 has 3000"),
            "{message}"
        );
    }

    #[test]
    fn reports_the_failing_payload_frame_in_a_batch_and_during_drain() {
        // 第一组是 ADR-0004 记录的双对象分界输入：右对象 −1 dB 时第 10 帧的 OAMD 多 1 字节，四个子流合计 8193 字节。
        // 每批读 8192 个采样，第 10 帧是第三批的第三帧。第二组只有 2047 个采样，失败的第 1 帧在排空时写出。
        /// 左、右两个对象的脉冲，每个脉冲为采样序号和幅度。
        type Pulses = [&'static [(usize, f32)]; 2];
        let cases: [(usize, Pulses, &str, &str); 2] = [
            (
                48_000,
                [
                    &[(8896, 0.125), (21_184, 0.5)],
                    &[(21_197, 0.595_886), (34_560, 0.25)],
                ],
                "-1",
                "frame 10: substreams total 8193 bytes",
            ),
            (
                2047,
                [&[(2010, 0.6)], &[(2023, 0.6)]],
                "0",
                "frame 1: substreams total 8521 bytes",
            ),
        ];
        for (samples, pulses, right_gain, expected) in cases {
            let dir = tempfile::tempdir().expect("临时目录");
            for (name, pulses) in ["left.wav", "right.wav"].into_iter().zip(pulses) {
                let mut pcm = vec![0.0_f32; samples];
                for &(position, value) in pulses {
                    *pcm.get_mut(position).expect("脉冲在输入范围内") = value;
                }
                let data: Vec<u8> = pcm.iter().flat_map(|sample| sample.to_le_bytes()).collect();
                std::fs::write(dir.path().join(name), wav_file(3, 1, 48_000, 32, &data))
                    .expect("写入 WAV");
            }
            let scene = format!(
                "object left.wav\nposition -1 1 0\nobject right.wav\nposition 1 1 0\ngain {right_gain}\n"
            );
            let scene_path = dir.path().join("pair.txt");
            std::fs::write(&scene_path, scene).expect("写入场景");
            let args = [
                scene_path.into_os_string(),
                dir.path().as_os_str().to_owned(),
                "112".into(),
            ];
            let message = run(args.into_iter()).expect_err("载荷超限");
            assert!(message.starts_with(expected), "{message}");
            assert!(!dir.path().join("pair.ac4").exists());
            assert!(!dir.path().join("pair.mp4").exists());
        }
    }
}
