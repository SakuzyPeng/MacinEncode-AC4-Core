//! 对象例程共用的场景文件解析与对象 WAV 读取，场景格式见 `macinencode object` 的说明（ADR-0004、ADR-0008 第 1 条）。
//! `macinencode ajoc` 另接受一行 `lfe FILE.wav`，指定动态核心的独立 LFE（ADR-0010 第 4 条）。

use std::fs::File;
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};

use macinencode_ac4_core::scene::{Event, Timeline};
use macinencode_ac4_core::{GainRamps, ObjectMetadata, RoomPosition};

use crate::wav::{Wav, skip};

/// 每次从每个 WAV 读取的采样数。
const READ_SAMPLES: usize = 8192;

/// 场景中各对象的 WAV，有 LFE 时最后是 LFE 的 WAV，已读到 `data` 块开头，采样数相同。
#[derive(Debug)]
pub struct ObjectInputs {
    inputs: Vec<(Wav, BufReader<File>, PathBuf)>,
}

impl ObjectInputs {
    /// 按场景的对象顺序打开 WAV，有 LFE 时最后打开 LFE。路径相对场景文件所在目录，各 WAV 须为单声道 48 kHz、
    /// 采样数相同。
    pub fn open(scene_path: &Path, scene: &Scene) -> Result<Self, String> {
        let base = scene_path.parent().unwrap_or_else(|| Path::new("."));
        let mut inputs: Vec<(Wav, BufReader<File>, PathBuf)> =
            Vec::with_capacity(scene.objects.len().saturating_add(1));
        let paths = scene
            .objects
            .iter()
            .enumerate()
            .map(|(index, object)| (format!("object {index}"), &object.path))
            .chain(scene.lfe.iter().map(|path| ("the LFE".to_owned(), path)));
        for (name, relative) in paths {
            let path = base.join(relative);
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
                    "{name} ({}) has {} samples, object 0 has {}",
                    path.display(),
                    samples_of(&wav),
                    samples_of(first)
                ));
            }
            inputs.push((wav, reader, path));
        }
        Ok(Self { inputs })
    }

    /// 每个对象的采样数。
    pub fn samples(&self) -> u64 {
        self.inputs.first().map_or(0, |(wav, _, _)| samples_of(wav))
    }

    /// 按块读出全部采样，每块按对象顺序交给 `push`，有 LFE 时最后一段是 LFE，最后跳过 `data` 块的填充字节。
    pub fn stream(
        self,
        mut push: impl FnMut(&[&[f32]]) -> Result<(), String>,
    ) -> Result<(), String> {
        self.stream_until(|block| push(block).map(|()| true))
    }

    /// 试编候选超限后可以提前结束本遍，下一候选会重新打开所有 WAV。
    pub fn stream_until(
        mut self,
        mut push: impl FnMut(&[&[f32]]) -> Result<bool, String>,
    ) -> Result<(), String> {
        let total = self.samples();
        let mut done = 0_u64;
        while done < total {
            let take = usize::try_from(total.saturating_sub(done))
                .map_or(READ_SAMPLES, |left| left.min(READ_SAMPLES));
            let mut pieces = Vec::with_capacity(self.inputs.len());
            for (wav, reader, path) in &mut self.inputs {
                let mut chunk = vec![0_u8; take.saturating_mul(wav.encoding.bytes())];
                reader
                    .read_exact(&mut chunk)
                    .map_err(|e| format!("{}: data chunk: {e}", path.display()))?;
                pieces.push(wav.encoding.decode(&chunk, |sample| sample as f32));
            }
            let slices: Vec<&[f32]> = pieces.iter().map(Vec::as_slice).collect();
            if !push(&slices)? {
                return Ok(());
            }
            done = done.saturating_add(u64::try_from(take).unwrap_or(u64::MAX));
        }
        for (wav, reader, path) in &mut self.inputs {
            skip(reader, wav.data_bytes % 2)
                .map_err(|e| format!("{}: data padding: {e}", path.display()))?;
        }
        Ok(())
    }
}

impl Scene {
    /// 各对象的元数据，顺序同场景。
    pub fn metadata(&self) -> Vec<ObjectMetadata> {
        self.objects
            .iter()
            .map(|object| object.metadata.clone())
            .collect()
    }
}

/// 一个 WAV 每声道的采样数。
fn samples_of(wav: &Wav) -> u64 {
    let bytes = u64::try_from(wav.encoding.bytes()).unwrap_or(u64::MAX);
    wav.data_bytes.checked_div(bytes).unwrap_or(0)
}

/// 读到 `data` 块开头为止，要求单声道、48 kHz。对象的位置由场景给出，WAV 的声道掩码不参与编码。
pub fn read_header(reader: &mut impl Read, file_bytes: Option<u64>) -> Result<Wav, String> {
    let wav = crate::wav::read_header(reader, file_bytes)?;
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
pub struct Scene {
    pub ramps: GainRamps,
    pub objects: Vec<SceneObject>,
    /// `lfe FILE.wav` 指定的独立 LFE，只用于 `macinencode ajoc` 的动态核心。
    pub lfe: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SceneObject {
    pub path: PathBuf,
    pub metadata: ObjectMetadata,
}

/// 解析场景文本，错误信息带行号。
pub fn parse_scene(text: &str) -> Result<Scene, String> {
    let mut ramps: Option<GainRamps> = None;
    let mut lfe: Option<PathBuf> = None;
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
            (["lfe", path], _) => {
                if lfe.is_some() {
                    return Err(error("lfe is given twice"));
                }
                lfe = Some(PathBuf::from(path));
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
        lfe,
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
    use crate::wav::tests::{extensible_format, wav_file, wav_with_format};
    use std::io::Cursor;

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
        assert_eq!(scene.lfe, None);
        let metadata: Vec<_> = scene.objects.into_iter().map(|obj| obj.metadata).collect();
        macinencode_ac4_core::ObjectSchedule::new(&metadata, scene.ramps).expect("示例事件可排块");
    }

    #[test]
    fn parses_one_lfe_line() {
        let scene = parse_scene("lfe low.wav\nobject a.wav\nposition 0 1 0\n").expect("场景合法");
        assert_eq!(scene.lfe.as_deref(), Some(Path::new("low.wav")));
        assert_eq!(scene.objects.len(), 1);
        let twice = parse_scene("lfe a.wav\nobject b.wav\nposition 0 1 0\nlfe c.wav\n");
        assert!(twice.is_err_and(|e| e.contains("line 4") && e.contains("twice")));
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
}
