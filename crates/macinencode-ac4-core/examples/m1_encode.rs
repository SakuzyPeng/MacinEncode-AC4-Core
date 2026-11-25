//! 把 48 kHz 单声道 WAV 编成 M1 码流，写出同步帧和 MP4 两种封装（ADR-0003）。需要开启 `spec-tables`。
//!
//! ```bash
//! MACINENCODE_SPEC_TABLES=<码表目录> cargo run --locked --features spec-tables --example m1_encode -- INPUT.wav OUT_DIR [SCALE_FACTOR]
//! ```
//!
//! 在 `OUT_DIR` 下写出与 `INPUT` 同名的 `.ac4`（同步帧）和 `.mp4`，已存在的文件不会被覆盖。
//! `SCALE_FACTOR` 是所有频带共用的比例因子，缺省为 100，即量化步长为 1。WAV 须为单声道 48 kHz，
//! 采样为 16、24、32 位整数或 32 位浮点。PCM 按块读取并流式送入编码器。
//!
//! MP4 的编辑列表呈现 `[D, D + N)`。同步帧不带编辑信息，有效区间由打印的 `D` 和 `N` 给出。
//! `D` 由推导得出，尚待独立解码验证（ADR-0003 第 9、12 条）。

use std::fs::File;
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use macinencode_ac4_core::{EditWindow, M1Config, M1Encoder, write_mp4, write_sync_frame};

#[path = "support/outputs.rs"]
mod outputs;

const USAGE: &str = "usage: m1_encode INPUT.wav OUT_DIR [SCALE_FACTOR]";

/// 单帧字节上限。ASF 谱数据最坏约 7.3 KB，见 `asf` 模块的测试。
const FRAME_LIMIT_BYTES: usize = 16_384;

/// 每次读取的采样数。
const READ_SAMPLES: usize = 8192;

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("{message}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), String> {
    let mut args = std::env::args_os().skip(1);
    let input = PathBuf::from(args.next().ok_or(USAGE)?);
    let out_dir = PathBuf::from(args.next().ok_or(USAGE)?);
    let scale_factor = match args.next() {
        Some(text) => text
            .to_str()
            .and_then(|text| text.parse::<u8>().ok())
            .ok_or("SCALE_FACTOR must be an integer in 0..=255")?,
        None => 100,
    };
    if args.next().is_some() {
        return Err(USAGE.to_owned());
    }
    let stem = input
        .file_stem()
        .ok_or_else(|| format!("{}: no file name", input.display()))?;

    let file = File::open(&input).map_err(|e| format!("{}: {e}", input.display()))?;
    let mut reader = BufReader::new(file);
    let wav = read_header(&mut reader).map_err(|e| format!("{}: {e}", input.display()))?;
    let config = M1Config {
        scale_factor,
        frame_limit_bytes: FRAME_LIMIT_BYTES,
    };
    let mut encoder = M1Encoder::new(config).map_err(|e| e.to_string())?;
    let mut raw_frames = Vec::new();
    let mut remaining = wav.data_bytes;
    let mut buffer = vec![0_u8; READ_SAMPLES.saturating_mul(wav.encoding.bytes())];
    while remaining > 0 {
        let take = usize::try_from(remaining).map_or(buffer.len(), |left| left.min(buffer.len()));
        let chunk = buffer.get_mut(..take).ok_or("read buffer is too small")?;
        reader
            .read_exact(chunk)
            .map_err(|e| format!("{}: data chunk: {e}", input.display()))?;
        let samples = wav.encoding.decode(chunk);
        let frames = encoder
            .push(&samples)
            .map_err(|e| format!("frame {}: {e}", encoder.frames_written()))?;
        raw_frames.extend(frames);
        remaining = remaining.saturating_sub(u64::try_from(take).unwrap_or(u64::MAX));
    }
    let written = encoder.frames_written();
    let (tail, record) = encoder
        .finish()
        .map_err(|e| format!("after frame {written}: {e}"))?;
    raw_frames.extend(tail);
    if record.input_samples == 0 {
        return Err(format!("{}: no samples to encode", input.display()));
    }

    let mut sync = Vec::new();
    for raw in &raw_frames {
        sync.extend(write_sync_frame(raw).map_err(|e| e.to_string())?);
    }
    let edit = EditWindow {
        delay: record.delay,
        samples: record.input_samples,
    };
    let mp4 = write_mp4(&raw_frames, edit).map_err(|e| e.to_string())?;
    let sync_path = with_suffix(&out_dir, stem, ".ac4");
    let mp4_path = with_suffix(&out_dir, stem, ".mp4");
    outputs::write_new_files(&[(sync_path.clone(), &sync), (mp4_path.clone(), &mp4)])?;
    println!(
        "wrote {} frames for {} samples (D = {}, first window at {}, scale factor {scale_factor}): {} ({} bytes), {} ({} bytes)",
        record.frames,
        record.input_samples,
        record.delay,
        record.first_window_start,
        sync_path.display(),
        sync.len(),
        mp4_path.display(),
        mp4.len()
    );
    Ok(())
}

/// `out_dir/stem` 加上 `suffix`。不用 `with_extension`，以免文件名中的点被当作扩展名。
fn with_suffix(out_dir: &Path, stem: &std::ffi::OsStr, suffix: &str) -> PathBuf {
    let mut name = stem.to_os_string();
    name.push(suffix);
    out_dir.join(name)
}

/// WAV 的采样编码。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Encoding {
    Int16,
    Int24,
    Int32,
    Float32,
}

impl Encoding {
    const fn bytes(self) -> usize {
        match self {
            Self::Int16 => 2,
            Self::Int24 => 3,
            Self::Int32 | Self::Float32 => 4,
        }
    }

    /// 把小端字节转成 [-1, 1) 的 f32。整数按满幅 2^(位数 − 1) 归一化。
    fn decode(self, bytes: &[u8]) -> Vec<f32> {
        match self {
            Self::Int16 => bytes
                .as_chunks::<2>()
                .0
                .iter()
                .map(|&sample| (f64::from(i16::from_le_bytes(sample)) / 32_768.0) as f32)
                .collect(),
            Self::Int24 => bytes
                .as_chunks::<3>()
                .0
                .iter()
                .map(|&[low, middle, high]| {
                    // 放在 i32 的高 24 位再算术右移，完成符号扩展。
                    let value = i32::from_le_bytes([0, low, middle, high]).wrapping_shr(8);
                    (f64::from(value) / 8_388_608.0) as f32
                })
                .collect(),
            Self::Int32 => bytes
                .as_chunks::<4>()
                .0
                .iter()
                .map(|&sample| (f64::from(i32::from_le_bytes(sample)) / 2_147_483_648.0) as f32)
                .collect(),
            Self::Float32 => bytes
                .as_chunks::<4>()
                .0
                .iter()
                .map(|&sample| f32::from_le_bytes(sample))
                .collect(),
        }
    }
}

/// WAV 头中编码所需的部分。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Wav {
    encoding: Encoding,
    /// `data` 块的字节数。
    data_bytes: u64,
}

/// `WAVE_FORMAT_PCM`、`WAVE_FORMAT_IEEE_FLOAT` 和 `WAVE_FORMAT_EXTENSIBLE`。
const FORMAT_PCM: u16 = 1;
const FORMAT_FLOAT: u16 = 3;
const FORMAT_EXTENSIBLE: u16 = 0xFFFE;

/// 读到 `data` 块开头为止，校验格式。不认识的块跳过，奇数长度的块后有一个填充字节。
fn read_header(reader: &mut impl Read) -> Result<Wav, String> {
    let mut riff = [0_u8; 12];
    reader
        .read_exact(&mut riff)
        .map_err(|e| format!("RIFF header: {e}"))?;
    let (id, rest) = riff.split_at(4);
    let (_, form) = rest.split_at(4);
    if id != b"RIFF" || form != b"WAVE" {
        return Err("not a RIFF WAVE file".to_owned());
    }
    let mut encoding = None;
    loop {
        let mut header = [0_u8; 8];
        reader
            .read_exact(&mut header)
            .map_err(|e| format!("no data chunk: {e}"))?;
        let (id, size) = header.split_at(4);
        let size = u64::from(u32::from_le_bytes(
            size.try_into().map_err(|_| "chunk size")?,
        ));
        match id {
            b"fmt " => {
                let length = usize::try_from(size).map_err(|_| "fmt chunk is too large")?;
                let mut body = vec![0_u8; length];
                reader
                    .read_exact(&mut body)
                    .map_err(|e| format!("fmt chunk: {e}"))?;
                encoding = Some(parse_format(&body)?);
                skip(reader, size % 2)?;
            }
            b"data" => {
                let encoding = encoding.ok_or("data chunk before fmt chunk")?;
                let width = u64::try_from(encoding.bytes()).map_err(|_| "sample width")?;
                if !size.is_multiple_of(width) {
                    return Err(format!(
                        "data chunk of {size} bytes is not a whole number of samples"
                    ));
                }
                return Ok(Wav {
                    encoding,
                    data_bytes: size,
                });
            }
            _ => skip(reader, size.saturating_add(size % 2))?,
        }
    }
}

fn skip(reader: &mut impl Read, bytes: u64) -> Result<(), String> {
    let skipped = std::io::copy(&mut reader.take(bytes), &mut std::io::sink())
        .map_err(|e| format!("chunk: {e}"))?;
    if skipped == bytes {
        Ok(())
    } else {
        Err("file ends inside a chunk".to_owned())
    }
}

/// 解析 `fmt ` 块：须为单声道、48 kHz，16、24、32 位整数或 32 位浮点。
fn parse_format(body: &[u8]) -> Result<Encoding, String> {
    let u16_at = |offset: usize| {
        offset
            .checked_add(2)
            .and_then(|end| body.get(offset..end))
            .and_then(|bytes| bytes.try_into().ok())
            .map(u16::from_le_bytes)
            .ok_or("fmt chunk is too short")
    };
    let u32_at = |offset: usize| {
        offset
            .checked_add(4)
            .and_then(|end| body.get(offset..end))
            .and_then(|bytes| bytes.try_into().ok())
            .map(u32::from_le_bytes)
            .ok_or("fmt chunk is too short")
    };
    let mut format = u16_at(0)?;
    let channels = u16_at(2)?;
    let sample_rate = u32_at(4)?;
    let block_align = u16_at(12)?;
    let bits = u16_at(14)?;
    if format == FORMAT_EXTENSIBLE {
        // 子格式 GUID 位于第 24 字节，前两个字节是实际的格式码。
        format = u16_at(24)?;
    }
    if channels != 1 {
        return Err(format!("expected 1 channel, found {channels}"));
    }
    if sample_rate != 48_000 {
        return Err(format!("expected 48000 Hz, found {sample_rate} Hz"));
    }
    let encoding = match (format, bits) {
        (FORMAT_PCM, 16) => Encoding::Int16,
        (FORMAT_PCM, 24) => Encoding::Int24,
        (FORMAT_PCM, 32) => Encoding::Int32,
        (FORMAT_FLOAT, 32) => Encoding::Float32,
        _ => {
            return Err(format!(
                "unsupported sample format {format} with {bits} bits"
            ));
        }
    };
    if usize::from(block_align) != encoding.bytes() {
        return Err(format!(
            "block align {block_align} does not match {bits}-bit mono"
        ));
    }
    Ok(encoding)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    /// 拼一个 WAV：`fmt ` 块之前插入一个奇数长度的未知块，用来检查填充字节。
    fn wav(format: u16, channels: u16, rate: u32, bits: u16, data: &[u8]) -> Vec<u8> {
        let block_align = channels.saturating_mul(bits / 8);
        let mut fmt = Vec::new();
        fmt.extend(format.to_le_bytes());
        fmt.extend(channels.to_le_bytes());
        fmt.extend(rate.to_le_bytes());
        fmt.extend(rate.saturating_mul(u32::from(block_align)).to_le_bytes());
        fmt.extend(block_align.to_le_bytes());
        fmt.extend(bits.to_le_bytes());
        let mut body = Vec::new();
        body.extend(b"WAVE");
        for (id, chunk) in [
            (b"junk", b"abc".as_slice()),
            (b"fmt ", &fmt),
            (b"data", data),
        ] {
            body.extend(id);
            body.extend(u32::try_from(chunk.len()).expect("块长度").to_le_bytes());
            body.extend(chunk);
            if chunk.len() % 2 == 1 {
                body.push(0);
            }
        }
        let mut file = b"RIFF".to_vec();
        file.extend(u32::try_from(body.len()).expect("文件长度").to_le_bytes());
        file.extend(body);
        file
    }

    fn read(file: &[u8]) -> Result<(Wav, Vec<f32>), String> {
        let mut cursor = Cursor::new(file);
        let wav = read_header(&mut cursor)?;
        let mut data = Vec::new();
        cursor.read_to_end(&mut data).map_err(|e| e.to_string())?;
        let samples = wav.encoding.decode(&data);
        Ok((wav, samples))
    }

    #[test]
    fn decodes_integer_and_float_samples() {
        let int16 = wav(1, 1, 48_000, 16, &[0x00, 0x80, 0xFF, 0x7F, 0x00, 0x00]);
        assert_eq!(
            read(&int16),
            Ok((
                Wav {
                    encoding: Encoding::Int16,
                    data_bytes: 6
                },
                vec![-1.0, 32_767.0 / 32_768.0, 0.0]
            ))
        );
        let int24 = wav(
            1,
            1,
            48_000,
            24,
            &[0x00, 0x00, 0x80, 0xFF, 0xFF, 0x7F, 0xFF, 0xFF, 0xFF],
        );
        let (_, samples) = read(&int24).expect("24 位整数");
        assert_eq!(
            samples,
            vec![
                -1.0,
                (8_388_607.0_f64 / 8_388_608.0) as f32,
                (-1.0_f64 / 8_388_608.0) as f32
            ]
        );
        let int32 = wav(1, 1, 48_000, 32, &i32::MIN.to_le_bytes());
        assert_eq!(read(&int32).expect("32 位整数").1, vec![-1.0]);
        let float = wav(
            3,
            1,
            48_000,
            32,
            &[0.25_f32.to_le_bytes(), (-0.5_f32).to_le_bytes()].concat(),
        );
        assert_eq!(read(&float).expect("32 位浮点").1, vec![0.25, -0.5]);
    }

    #[test]
    fn accepts_the_extensible_format_by_its_subformat() {
        let mut file = wav(FORMAT_EXTENSIBLE, 1, 48_000, 32, &0.5_f32.to_le_bytes());
        // 把 fmt 块扩成 40 字节，子格式 GUID 的前两个字节取 IEEE 浮点。
        let fmt_at = file
            .windows(4)
            .position(|window| window == b"fmt ")
            .expect("fmt 块");
        let body_at = fmt_at.checked_add(8).expect("不溢出");
        let mut extension = vec![22, 0, 32, 0, 4, 0, 0, 0];
        extension.extend(FORMAT_FLOAT.to_le_bytes());
        extension.extend([0; 14]);
        let insert_at = body_at.checked_add(16).expect("不溢出");
        file.splice(insert_at..insert_at, extension);
        *file
            .get_mut(fmt_at.checked_add(4).expect("不溢出"))
            .expect("块长度") = 40;
        let riff_size =
            u32::try_from(file.len().checked_sub(8).expect("不下溢")).expect("文件长度");
        file.splice(4..8, riff_size.to_le_bytes());
        assert_eq!(read(&file).expect("扩展格式").1, vec![0.5]);
    }

    #[test]
    fn rejects_unsupported_layouts() {
        assert!(read(&wav(1, 2, 48_000, 16, &[0; 4])).is_err_and(|e| e.contains("1 channel")));
        assert!(read(&wav(1, 1, 44_100, 16, &[0; 2])).is_err_and(|e| e.contains("48000")));
        assert!(read(&wav(1, 1, 48_000, 8, &[0; 2])).is_err_and(|e| e.contains("unsupported")));
        assert!(read(&wav(1, 1, 48_000, 16, &[0; 3])).is_err_and(|e| e.contains("whole number")));
        assert!(read(b"RIFF\0\0\0\0AVI ").is_err_and(|e| e.contains("RIFF WAVE")));
    }

    #[test]
    fn output_names_keep_dots_in_the_stem() {
        let path = with_suffix(Path::new("out"), std::ffi::OsStr::new("take.2"), ".ac4");
        assert_eq!(path, Path::new("out").join("take.2.ac4"));
    }
}
