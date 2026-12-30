//! 把 48 kHz 单声道 WAV 编成 AC-4 码流，写出同步帧和 MP4 两种封装（ADR-0003）。需要开启 `spec-tables`。
//!
//! ```bash
//! MACINENCODE_SPEC_TABLES=<码表目录> cargo run --locked --features spec-tables --example mono_encode -- INPUT.wav OUT_DIR [--adaptive|--refine] [SCALE_FACTOR]
//! ```
//!
//! 在 `OUT_DIR` 下写出与 `INPUT` 同名的 `.ac4`（同步帧）和 `.mp4`，已存在的文件不会被覆盖。
//! `SCALE_FACTOR` 缺省为 160。固定模式把该值用于所有块，`--adaptive` 和 `--refine` 将其作为上限。
//! `--refine` 用有限前视试调重叠长块的比例因子。WAV 须为单声道 48 kHz，
//! 采样为 16、24、32 位整数或 32 位浮点。PCM 按块读取并流式送入编码器。
//!
//! MP4 的编辑列表呈现 `[D, D + N)`。同步帧不带编辑信息，有效区间由打印的 `D` 和 `N` 给出。
//! `D` 的独立解码测量见 ADR-0003。

use std::fs::File;
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use macinencode_ac4_core::{EditWindow, MonoConfig, MonoEncoder, write_mp4, write_sync_frame};

#[path = "support/outputs.rs"]
mod outputs;
#[path = "support/wav.rs"]
mod wav;

use wav::{Wav, skip};

const USAGE: &str = "usage: mono_encode INPUT.wav OUT_DIR [--adaptive|--refine] [SCALE_FACTOR]";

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
    let mut args = std::env::args_os().skip(1).peekable();
    let input = PathBuf::from(args.next().ok_or(USAGE)?);
    let out_dir = PathBuf::from(args.next().ok_or(USAGE)?);
    let mode = args.next_if(|text| text == "--adaptive" || text == "--refine");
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
    let stem = input
        .file_stem()
        .ok_or_else(|| format!("{}: no file name", input.display()))?;

    let file = File::open(&input).map_err(|e| format!("{}: {e}", input.display()))?;
    let metadata = file
        .metadata()
        .map_err(|e| format!("{}: {e}", input.display()))?;
    let file_bytes = metadata.is_file().then_some(metadata.len());
    let mut reader = BufReader::new(file);
    let wav =
        read_header(&mut reader, file_bytes).map_err(|e| format!("{}: {e}", input.display()))?;
    let config = MonoConfig {
        scale_factor,
        frame_limit_bytes: FRAME_LIMIT_BYTES,
    };
    let mode = mode.as_deref().and_then(|m| m.to_str());
    let (encoder, scale_label) = match mode {
        Some("--refine") => (
            MonoEncoder::new_locally_refined(config),
            "locally refined scale factor ceiling",
        ),
        Some("--adaptive") => (
            MonoEncoder::new_block_adaptive(config),
            "block-adaptive scale factor ceiling",
        ),
        _ => (MonoEncoder::new(config), "scale factor"),
    };
    let mut encoder = encoder.map_err(|e| e.to_string())?;
    let refine = mode == Some("--refine");
    let mut raw_frames = Vec::new();
    let mut remaining = wav.data_bytes;
    let mut buffer = vec![0_u8; READ_SAMPLES.saturating_mul(wav.encoding.bytes())];
    while remaining > 0 {
        let take = usize::try_from(remaining).map_or(buffer.len(), |left| left.min(buffer.len()));
        let chunk = buffer.get_mut(..take).ok_or("read buffer is too small")?;
        reader
            .read_exact(chunk)
            .map_err(|e| format!("{}: data chunk: {e}", input.display()))?;
        let samples = wav.encoding.decode(chunk, |sample| sample as f32);
        let frames = encoder
            .push(&samples)
            .map_err(|e| frame_error(e, encoder.frames_written(), refine))?;
        raw_frames.extend(frames);
        remaining = remaining.saturating_sub(u64::try_from(take).unwrap_or(u64::MAX));
    }
    skip(&mut reader, wav.data_bytes % 2)
        .map_err(|e| format!("{}: data padding: {e}", input.display()))?;
    let record = encoder
        .finish_into(&mut raw_frames)
        .map_err(|e| frame_error(e, raw_frames.len(), refine))?;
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
        "wrote {} frames for {} samples (D = {}, first window at {}, {scale_label} {scale_factor}): {} ({} bytes), {} ({} bytes)",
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

/// 写帧失败时的消息。`written` 是失败时已写出的帧数。固定和块自适应量化时它就是失败的帧号；
/// 局部细化会先试编后续长块，只报告已写出的帧数。
fn frame_error(
    error: impl std::fmt::Display,
    written: impl std::fmt::Display,
    refine: bool,
) -> String {
    if refine {
        format!("after writing {written} frames: {error}")
    } else {
        format!("frame {written}: {error}")
    }
}

/// `out_dir/stem` 加上 `suffix`。不用 `with_extension`，以免文件名中的点被当作扩展名。
fn with_suffix(out_dir: &Path, stem: &std::ffi::OsStr, suffix: &str) -> PathBuf {
    let mut name = stem.to_os_string();
    name.push(suffix);
    out_dir.join(name)
}

/// 中置声道在 WAVEFORMATEXTENSIBLE 声道掩码中的位。
const SPEAKER_FRONT_CENTER: u32 = 0x4;

/// 读到 `data` 块开头为止，并检查单声道的输入约束：单声道、48 kHz，声道位置为中置或未指定。
fn read_header(reader: &mut impl Read, file_bytes: Option<u64>) -> Result<Wav, String> {
    let wav = wav::read_header(reader, file_bytes)?;
    if let Some(mask) = wav.channel_mask
        && !matches!(mask, 0 | SPEAKER_FRONT_CENTER)
    {
        return Err(format!(
            "channel mask {mask:#010x} cannot be represented by mono"
        ));
    }
    if wav.channels != 1 {
        return Err(format!("expected 1 channel, found {}", wav.channels));
    }
    if wav.sample_rate != 48_000 {
        return Err(format!("expected 48000 Hz, found {} Hz", wav.sample_rate));
    }
    Ok(wav)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    use wav::tests::{extensible_format, wav_file, wav_with_format};

    fn read(file: &[u8]) -> Result<Wav, String> {
        read_header(&mut Cursor::new(file), Some(file.len() as u64))
    }

    #[test]
    fn accepts_mono_at_48_khz_with_a_center_or_unspecified_position() {
        assert!(read(&wav_file(1, 1, 48_000, 16, &[0; 2])).is_ok());
        for mask in [0, 4] {
            let fmt = extensible_format(1, 1, 16, 16, mask);
            let wav = read(&wav_with_format(&fmt, &[0; 2])).expect("单声道");
            assert_eq!(wav.channel_mask, Some(mask));
        }
    }

    #[test]
    fn rejects_layouts_that_mono_cannot_represent() {
        assert!(read(&wav_file(1, 2, 48_000, 16, &[0; 4])).is_err_and(|e| e.contains("1 channel")));
        assert!(read(&wav_file(1, 1, 44_100, 16, &[0; 2])).is_err_and(|e| e.contains("48000")));
        for mask in [0x8, 0x1, 0x5] {
            let fmt = extensible_format(1, 1, 16, 16, mask);
            assert!(
                read(&wav_with_format(&fmt, &[0; 2])).is_err_and(|e| e.contains("channel mask"))
            );
        }
    }

    #[test]
    fn output_names_keep_dots_in_the_stem() {
        let path = with_suffix(Path::new("out"), std::ffi::OsStr::new("take.2"), ".ac4");
        assert_eq!(path, Path::new("out").join("take.2.ac4"));
    }
}
