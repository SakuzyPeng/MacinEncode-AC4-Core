//! 把 48 kHz 六声道 WAV 编成 ADR-0005 的声道式 5.1 码流，写出同步帧和 MP4 两种封装。需要开启 `spec-tables`。
//!
//! ```bash
//! MACINENCODE_SPEC_TABLES=<码表目录> cargo run --locked --features spec-tables --example five_one_encode -- INPUT.wav OUT_DIR [SCALE_FACTOR]
//! ```
//!
//! 在 `OUT_DIR` 下写出与 `INPUT` 同名的 `.ac4`（同步帧）和 `.mp4`，已存在的文件不会被覆盖。
//! WAV 须为 48 kHz 六声道，声道依次是 L、R、C、LFE、Ls、Rs。WAVEFORMATEXTENSIBLE 的声道掩码可为 0x3F（后环绕）、
//! 0x60F（侧环绕）或 0（未指定），两种环绕位置都按 Ls、Rs 编码；其他格式没有掩码，按同一顺序解释。
//! 采样为 16、24、32 位整数或 32 位浮点。每个声道按块自适应比例因子量化，`SCALE_FACTOR` 为上限，缺省为 160。
//! LFE 须预先低通到前 7 个比例因子带（约 328 Hz）以内，否则按 ADR-0005 第 4 条报告首个超限帧。
//!
//! MP4 的编辑列表呈现 `[D, D + N)`。比较未裁剪的同步帧时，沿用 ADR-0005 为对应解码器实测的采样偏移。

use std::ffi::OsString;
use std::fs::File;
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use macinencode_ac4_core::{
    EditWindow, Error, FIVE_ONE_CHANNELS, FiveOneConfig, FiveOneEncoder, write_five_one_mp4,
    write_sync_frame,
};

#[path = "support/outputs.rs"]
mod outputs;
#[path = "support/wav.rs"]
mod wav;

use wav::{Wav, skip};

const USAGE: &str = "usage: five_one_encode INPUT.wav OUT_DIR [SCALE_FACTOR]";

/// 含 TOC 的整帧字节上限。写帧器另按 ADR-0005 限制两个子流的总长度。
const FRAME_LIMIT_BYTES: usize = 65_536;

/// 每次读取的采样帧数，每帧含六个声道的采样。
const READ_FRAMES: usize = 8192;

/// 5.1 的 MIME codecs 参数：码流版本 2、presentation 版本 1、`md_compat = 1`（`TS103190-2:v1.3.1:E.13`）。
const CODECS: &str = "ac-4.02.01.01";

/// WAVEFORMATEXTENSIBLE 中按 L、R、C、LFE、Ls、Rs 排列的两种 5.1 声道掩码：后环绕和侧环绕。
const FIVE_ONE_BACK: u32 = 0x3F;
const FIVE_ONE_SIDE: u32 = 0x60F;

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
    let input = PathBuf::from(args.next().ok_or(USAGE)?);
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
    let stem = input
        .file_stem()
        .ok_or_else(|| format!("{}: no file name", input.display()))?;

    let file = File::open(&input).map_err(|e| format!("{}: {e}", input.display()))?;
    let metadata = file
        .metadata()
        .map_err(|e| format!("{}: {e}", input.display()))?;
    let mut reader = BufReader::new(file);
    let wav = read_header(&mut reader, metadata.is_file().then_some(metadata.len()))
        .map_err(|e| format!("{}: {e}", input.display()))?;
    let config = FiveOneConfig {
        scale_factor,
        frame_limit_bytes: FRAME_LIMIT_BYTES,
    };
    let mut encoder = FiveOneEncoder::new(config).map_err(|e| e.to_string())?;
    let frame_bytes = FIVE_ONE_CHANNELS.saturating_mul(wav.encoding.bytes());
    let mut buffer = vec![0_u8; READ_FRAMES.saturating_mul(frame_bytes)];
    let mut raw_frames = Vec::new();
    let mut remaining = wav.data_bytes;
    while remaining > 0 {
        let take = usize::try_from(remaining).map_or(buffer.len(), |left| left.min(buffer.len()));
        let chunk = buffer.get_mut(..take).ok_or("read buffer is too small")?;
        reader
            .read_exact(chunk)
            .map_err(|e| format!("{}: data chunk: {e}", input.display()))?;
        let interleaved = wav.encoding.decode(chunk, |sample| sample as f32);
        let channels = deinterleave(&interleaved);
        let pieces = channels.each_ref().map(Vec::as_slice);
        raw_frames.extend(
            encoder
                .push(&pieces)
                .map_err(|e| frame_error(e, encoder.frames_written()))?,
        );
        remaining = remaining.saturating_sub(u64::try_from(take).unwrap_or(u64::MAX));
    }
    skip(&mut reader, wav.data_bytes % 2)
        .map_err(|e| format!("{}: data padding: {e}", input.display()))?;
    let record = encoder
        .finish_into(&mut raw_frames)
        .map_err(|e| frame_error(e, raw_frames.len()))?;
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
    let mp4 = write_five_one_mp4(&raw_frames, edit).map_err(|e| e.to_string())?;
    let sync_path = with_suffix(&out_dir, stem, ".ac4");
    let mp4_path = with_suffix(&out_dir, stem, ".mp4");
    outputs::write_new_files(&[(sync_path.clone(), &sync), (mp4_path.clone(), &mp4)])?;
    Ok(format!(
        "wrote {} frames of 5.1 for {} samples per channel (D = {}, first window at {}, \
         block-adaptive scale factor ceiling {scale_factor}, codecs {CODECS}): {} ({} bytes), {} ({} bytes)",
        record.frames,
        record.input_samples,
        record.delay,
        record.first_window_start,
        sync_path.display(),
        sync.len(),
        mp4_path.display(),
        mp4.len()
    ))
}

fn frame_error(error: Error, next_frame: impl std::fmt::Display) -> String {
    match error {
        Error::LfeOutOfBand { .. } => error.to_string(),
        _ => format!("frame {next_frame}: {error}"),
    }
}

/// 把交织的六声道采样拆成 L、R、C、LFE、Ls、Rs 六路。
fn deinterleave(interleaved: &[f32]) -> [Vec<f32>; FIVE_ONE_CHANNELS] {
    let frames = interleaved
        .len()
        .checked_div(FIVE_ONE_CHANNELS)
        .unwrap_or(0);
    let mut channels: [Vec<f32>; FIVE_ONE_CHANNELS] =
        core::array::from_fn(|_| Vec::with_capacity(frames));
    for frame in interleaved.as_chunks::<FIVE_ONE_CHANNELS>().0 {
        for (channel, &sample) in channels.iter_mut().zip(frame) {
            channel.push(sample);
        }
    }
    channels
}

/// `out_dir/stem` 加上 `suffix`。不用 `with_extension`，以免文件名中的点被当作扩展名。
fn with_suffix(out_dir: &Path, stem: &std::ffi::OsStr, suffix: &str) -> PathBuf {
    let mut name = stem.to_os_string();
    name.push(suffix);
    out_dir.join(name)
}

/// 读到 `data` 块开头为止，并检查 5.1 的输入约束：六声道、48 kHz，声道掩码为 5.1 或未指定。
fn read_header(reader: &mut impl Read, file_bytes: Option<u64>) -> Result<Wav, String> {
    let wav = wav::read_header(reader, file_bytes)?;
    if wav.channels != 6 {
        return Err(format!("expected 6 channels, found {}", wav.channels));
    }
    if let Some(mask) = wav.channel_mask
        && !matches!(mask, 0 | FIVE_ONE_BACK | FIVE_ONE_SIDE)
    {
        return Err(format!(
            "channel mask {mask:#010x} is not a 5.1 layout in L, R, C, LFE, Ls, Rs order"
        ));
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
    fn accepts_six_channels_at_48_khz_in_wave_order() {
        assert!(read(&wav_file(1, 6, 48_000, 16, &[0; 12])).is_ok());
        for mask in [0, FIVE_ONE_BACK, FIVE_ONE_SIDE] {
            let fmt = extensible_format(6, 1, 16, 16, mask);
            let wav = read(&wav_with_format(&fmt, &[0; 12])).expect("5.1");
            assert_eq!(wav.channel_mask, Some(mask));
        }
    }

    #[test]
    fn rejects_inputs_outside_the_five_one_layout() {
        assert!(
            read(&wav_file(1, 2, 48_000, 16, &[0; 4])).is_err_and(|e| e.contains("6 channels"))
        );
        assert!(read(&wav_file(1, 6, 44_100, 16, &[0; 12])).is_err_and(|e| e.contains("48000")));
        for mask in [0x63F, 0x3F0, 0x107] {
            let fmt = extensible_format(6, 1, 16, 16, mask);
            assert!(
                read(&wav_with_format(&fmt, &[0; 12])).is_err_and(|e| e.contains("channel mask"))
            );
        }
    }

    #[test]
    fn deinterleaves_in_wave_order() {
        let interleaved: Vec<f32> = (0..12_u8).map(f32::from).collect();
        let [l, r, c, lfe, ls, rs] = deinterleave(&interleaved);
        assert_eq!(
            [l, r, c, lfe, ls, rs],
            [
                vec![0.0, 6.0],
                vec![1.0, 7.0],
                vec![2.0, 8.0],
                vec![3.0, 9.0],
                vec![4.0, 10.0],
                vec![5.0, 11.0]
            ]
        );
    }

    /// 六声道 16 位 PCM：全带声道是各不相同的锯齿波，LFE 是频率为 `lfe_hz` 的正弦。
    fn five_one_pcm(frames: u16, lfe_hz: f64) -> Vec<u8> {
        let mut bytes = Vec::new();
        for t in 0..frames {
            let phase = f64::from(t) / 48_000.0;
            let lfe = 0.3 * 32_767.0 * libm::sin(core::f64::consts::TAU * lfe_hz * phase);
            for channel in 0..6_u16 {
                let sample = if channel == 3 {
                    lfe as i16
                } else {
                    let period = 50_u16.saturating_add(channel.saturating_mul(37));
                    let value = t.checked_rem(period).expect("周期非零");
                    i16::try_from(value).expect("小值").saturating_mul(40)
                };
                bytes.extend(sample.to_le_bytes());
            }
        }
        bytes
    }

    #[test]
    fn encodes_a_five_one_wav() {
        let dir = tempfile::tempdir().expect("临时目录");
        let input = dir.path().join("mix.wav");
        let fmt = extensible_format(6, 1, 16, 16, FIVE_ONE_SIDE);
        std::fs::write(&input, wav_with_format(&fmt, &five_one_pcm(3000, 50.0))).expect("写入 WAV");
        let args = [input.into_os_string(), dir.path().as_os_str().to_owned()];
        let summary = run(args.into_iter()).expect("应能编码");
        assert!(
            summary.contains("wrote 4 frames of 5.1 for 3000 samples per channel (D = 3392"),
            "{summary}"
        );
        assert!(summary.contains("codecs ac-4.02.01.01"), "{summary}");
        let sync = std::fs::read(dir.path().join("mix.ac4")).expect("同步帧");
        assert_eq!(sync.get(..2), Some([0xAC, 0x41].as_slice()));
        let mp4 = std::fs::read(dir.path().join("mix.mp4")).expect("MP4");
        assert!(mp4.windows(4).any(|w| w == b"dac4"));

        // 第二批输入从第 4 帧开始，LFE 在第 5 帧才出现 997 Hz。
        let loud = dir.path().join("loud.wav");
        let mut pcm = vec![0; 10_240 * 6 * 2];
        pcm.extend(five_one_pcm(2048, 997.0));
        std::fs::write(&loud, wav_file(1, 6, 48_000, 16, &pcm)).expect("写入 WAV");
        let args = [loud.into_os_string(), dir.path().as_os_str().to_owned()];
        let message = run(args.into_iter()).expect_err("LFE 带外");
        assert!(
            message.starts_with("the LFE input of frame 5 "),
            "{message}"
        );
        assert!(!dir.path().join("loud.ac4").exists());
        assert!(!dir.path().join("loud.mp4").exists());
    }

    #[test]
    fn reports_the_failing_payload_frame_in_a_batch_and_during_drain() {
        for (samples, positions, centre, expected_frame, expected_bytes) in [
            (8192, [4800, 4813, 4826], 0.001803_f32, 2, 8193),
            (2047, [2010, 2023, 2036], 0.5, 1, 9029),
        ] {
            let mut pcm = vec![[0.0_f32; FIVE_ONE_CHANNELS]; samples];
            for (channel, (position, value)) in
                positions.into_iter().zip([0.5, 0.5, centre]).enumerate()
            {
                let frame = pcm.get_mut(position).expect("脉冲在输入范围内");
                *frame.get_mut(channel).expect("前三个声道") = value;
            }
            let data: Vec<u8> = pcm
                .iter()
                .flatten()
                .flat_map(|sample| sample.to_le_bytes())
                .collect();
            let dir = tempfile::tempdir().expect("临时目录");
            let input = dir.path().join("pulses.wav");
            std::fs::write(&input, wav_file(3, 6, 48_000, 32, &data)).expect("写入 WAV");
            let args = [input.into_os_string(), dir.path().as_os_str().to_owned()];
            let message = run(args.into_iter()).expect_err("载荷超限");
            assert!(
                message.starts_with(&format!(
                    "frame {expected_frame}: 5.1 substreams total {expected_bytes} bytes"
                )),
                "{message}"
            );
            assert!(!dir.path().join("pulses.ac4").exists());
            assert!(!dir.path().join("pulses.mp4").exists());
        }
    }
}
