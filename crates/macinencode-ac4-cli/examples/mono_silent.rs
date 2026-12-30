//! 写出单声道全零谱样本：同一组 `raw_ac4_frame` 分别封装成同步帧和 MP4，供独立解码器做结构验收
//! （ADR-0003 第 12 条）。
//!
//! ```bash
//! cargo run --example mono_silent -- OUT_DIR [FRAMES] [DELAY]
//! ```
//!
//! 在 `OUT_DIR` 下写出 `mono_silent.ac4` 和 `mono_silent.mp4`，已存在的文件不会被覆盖。`FRAMES` 缺省为 12，
//! `DELAY` 缺省为 0。MP4 的编辑列表呈现 `[DELAY, FRAMES × 2048)`。`reference_scale_factor` 取 100，
//! 与 ADR-0003 互操作记录的正例相同，所以 12 帧时同步帧文件与正例逐字节相同。
//!
//! 全零谱样本只能检验结构，不能检验编码延迟和音频质量。

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use macinencode_ac4_core::{
    EditWindow, FRAME_LENGTH, LongFrameSpectrum, SequenceCounter, write_mp4, write_raw_frame,
    write_sync_frame,
};

#[path = "../src/write_files.rs"]
mod outputs;

const USAGE: &str = "usage: mono_silent OUT_DIR [FRAMES] [DELAY]";

/// 单帧字节上限。全零谱帧只有 22 字节。
const FRAME_LIMIT_BYTES: usize = 64;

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
    let mut args = std::env::args().skip(1);
    let out_dir = PathBuf::from(args.next().ok_or(USAGE)?);
    let frame_count: usize = parse_or(args.next(), 12, "FRAMES")?;
    let delay: u64 = parse_or(args.next(), 0, "DELAY")?;
    if args.next().is_some() {
        return Err(USAGE.to_owned());
    }
    let (edit, media_samples) = sample_edit(frame_count, delay)?;

    let spectrum = LongFrameSpectrum::zero(100);
    let mut counter = SequenceCounter::FIRST;
    let mut raw_frames = Vec::with_capacity(frame_count);
    let mut sync_stream = Vec::new();
    for _ in 0..frame_count {
        let raw =
            write_raw_frame(counter, &spectrum, FRAME_LIMIT_BYTES).map_err(|e| e.to_string())?;
        sync_stream.extend(write_sync_frame(&raw).map_err(|e| e.to_string())?);
        raw_frames.push(raw);
        counter = counter.next();
    }

    let mp4 = write_mp4(&raw_frames, edit).map_err(|e| e.to_string())?;

    write_outputs(&out_dir, &sync_stream, &mp4)?;
    println!(
        "wrote {frame_count} frames: mono_silent.ac4 ({} bytes), mono_silent.mp4 ({} bytes), edit [{delay}, {})",
        sync_stream.len(),
        mp4.len(),
        media_samples
    );
    Ok(())
}

/// 版本 0 的 mdhd 时长占 32 位，elst 的 media_time 占有符号 32 位。
fn sample_edit(frame_count: usize, delay: u64) -> Result<(EditWindow, u32), &'static str> {
    if frame_count == 0 {
        return Err("FRAMES must be at least 1");
    }
    let media_samples = u32::try_from(frame_count)
        .ok()
        .and_then(|count| count.checked_mul(FRAME_LENGTH))
        .ok_or("FRAMES exceeds the 32-bit MP4 media duration")?;
    let samples = u64::from(media_samples)
        .checked_sub(delay)
        .filter(|samples| *samples > 0)
        .ok_or("DELAY must be smaller than FRAMES × 2048")?;
    i32::try_from(delay).map_err(|_| "DELAY exceeds the signed 32-bit MP4 media time")?;
    Ok((EditWindow { delay, samples }, media_samples))
}

fn parse_or<T: std::str::FromStr>(
    arg: Option<String>,
    default: T,
    name: &str,
) -> Result<T, String> {
    arg.map_or(Ok(default), |text| {
        text.parse()
            .map_err(|_| format!("{name} must be a non-negative integer"))
    })
}

/// 两个路径都成功新建后才写数据。创建或写入失败时，清理本次取得的文件。
fn write_outputs(out_dir: &Path, sync: &[u8], mp4: &[u8]) -> Result<(), String> {
    outputs::write_new_files(&[
        (out_dir.join("mono_silent.ac4"), sync),
        (out_dir.join("mono_silent.mp4"), mp4),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn validates_the_edit_before_generating_frames() {
        assert!(sample_edit(0, 0).is_err());
        assert!(sample_edit(2_097_152, 0).is_err());
        assert!(sample_edit(usize::MAX, 0).is_err());
        assert!(sample_edit(1, 2048).is_err());
        assert!(sample_edit(1_048_577, 1 << 31).is_err());
        assert_eq!(
            sample_edit(1, 2047),
            Ok((
                EditWindow {
                    delay: 2047,
                    samples: 1
                },
                2048
            ))
        );
        assert!(sample_edit(2_097_151, (1 << 31) - 1).is_ok());
    }

    #[test]
    fn existing_output_survives_and_the_pair_can_be_retried() -> std::io::Result<()> {
        let dir = tempfile::tempdir()?;
        let sync = dir.path().join("mono_silent.ac4");
        let mp4 = dir.path().join("mono_silent.mp4");
        for (existing, other) in [(&mp4, &sync), (&sync, &mp4)] {
            fs::write(existing, b"original")?;
            assert!(write_outputs(dir.path(), b"sync", b"mp4").is_err());
            assert_eq!(fs::read(existing)?, b"original");
            assert!(!other.try_exists()?);
            fs::remove_file(existing)?;
        }
        write_outputs(dir.path(), b"sync", b"mp4").expect("冲突解除后可重新运行");
        assert_eq!(fs::read(sync)?, b"sync");
        assert_eq!(fs::read(mp4)?, b"mp4");
        Ok(())
    }
}
