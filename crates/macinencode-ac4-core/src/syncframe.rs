//! `ac4_syncframe` 封装（`TS103190-1:v1.4.1:G.3`，Part 2 经 `TS103190-2:v1.3.1:C` 沿用）。
//!
//! 单声道固定使用带 CRC 的同步字 0xAC41（ADR-0003 第 8 条）。`frame_size` 是随后 `raw_ac4_frame` 的字节数：
//! 小于 0xFFFF 时写 16 位，否则先写 0xFFFF 再写 24 位（`TS103190-1:v1.4.1:G.3.2`）。
//! CRC 覆盖 `frame_size` 字段和 `raw_ac4_frame`，不含同步字（`TS103190-1:v1.4.1:G.4.2`）。

use crate::crc::Crc16;
use crate::error::{Error, Result};

/// 带 CRC 的同步字（`TS103190-1:v1.4.1:G.4.1`）。
pub const SYNC_WORD: u16 = 0xAC41;

/// 16 位 `frame_size` 的转义值，后面跟 24 位帧长。
const FRAME_SIZE_ESCAPE: u16 = 0xFFFF;

/// 24 位 `frame_size` 能表示的最大帧长。
const MAX_FRAME_SIZE: usize = 0x00FF_FFFF;

/// 把一个 `raw_ac4_frame` 封装成带 CRC 的同步帧。
///
/// # Errors
///
/// 空帧返回 [`Error::EmptyRawFrame`]。超过 24 位 `frame_size` 上限时返回 [`Error::SyncFrameTooLarge`]。
pub fn write_sync_frame(raw_frame: &[u8]) -> Result<Vec<u8>> {
    if raw_frame.is_empty() {
        return Err(Error::EmptyRawFrame { index: None });
    }
    let size = raw_frame.len();
    let mut frame_size = Vec::with_capacity(5);
    match u16::try_from(size) {
        Ok(short) if short != FRAME_SIZE_ESCAPE => {
            frame_size.extend_from_slice(&short.to_be_bytes())
        }
        _ if size <= MAX_FRAME_SIZE => {
            frame_size.extend_from_slice(&FRAME_SIZE_ESCAPE.to_be_bytes());
            let long = u32::try_from(size).map_err(|_| Error::SyncFrameTooLarge { bytes: size })?;
            // 24 位帧长取 u32 大端表示的后 3 字节。
            frame_size.extend(long.to_be_bytes().into_iter().skip(1));
        }
        _ => return Err(Error::SyncFrameTooLarge { bytes: size }),
    }
    let mut crc = Crc16::new();
    crc.update(&frame_size);
    crc.update(raw_frame);
    let mut out = Vec::with_capacity(size.saturating_add(9));
    out.extend_from_slice(&SYNC_WORD.to_be_bytes());
    out.extend_from_slice(&frame_size);
    out.extend_from_slice(raw_frame);
    out.extend_from_slice(&crc.value().to_be_bytes());
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::{LongFrameSpectrum, SequenceCounter, write_raw_frame};
    use sha2::{Digest, Sha256};

    /// ADR-0003 中经独立解码验证的 12 帧正例的 SHA-256。
    const POSITIVE_SAMPLE_SHA256: &str =
        "2df01a8e8aacd41b348fbae9ed12d89370f241184061c228193040f9c9c6e217";

    #[test]
    fn reproduces_the_adr_0003_positive_sample() {
        let spectrum = LongFrameSpectrum::zero(100);
        let mut counter = SequenceCounter::FIRST;
        let mut stream = Vec::new();
        for _ in 0..12 {
            let raw = write_raw_frame(counter, &spectrum, 64).expect("帧应放得下");
            stream.extend(write_sync_frame(&raw).expect("同步帧应放得下"));
            counter = counter.next();
        }
        assert_eq!(stream.len(), 336);
        assert_eq!(
            format!("{:x}", Sha256::digest(&stream)),
            POSITIVE_SAMPLE_SHA256
        );
    }

    #[test]
    fn rejects_empty_raw_frames() {
        assert_eq!(
            write_sync_frame(&[]),
            Err(Error::EmptyRawFrame { index: None })
        );
    }

    #[test]
    fn crc_check_over_payload_and_crc_word_is_zero() {
        let sync = write_sync_frame(&[0x12, 0x34, 0x56]).expect("应放得下");
        assert_eq!(sync.get(..4), Some([0xAC, 0x41, 0x00, 0x03].as_slice()));
        // G.4.2：保护范围后接 crc_word 一起计算，结果应为 0。
        let mut crc = Crc16::new();
        crc.update(sync.get(2..).expect("同步字之后的部分"));
        assert_eq!(crc.value(), 0);
    }

    #[test]
    fn frame_size_switches_to_24_bits_at_0xffff() {
        let below = write_sync_frame(&vec![0; 0xFFFE]).expect("应放得下");
        assert_eq!(below.get(2..4), Some([0xFF, 0xFE].as_slice()));
        assert_eq!(below.len(), 2 + 2 + 0xFFFE + 2);

        let at = write_sync_frame(&vec![0; 0xFFFF]).expect("应放得下");
        assert_eq!(
            at.get(2..7),
            Some([0xFF, 0xFF, 0x00, 0xFF, 0xFF].as_slice())
        );
        assert_eq!(at.len(), 2 + 5 + 0xFFFF + 2);
        let mut crc = Crc16::new();
        crc.update(at.get(2..).expect("同步字之后的部分"));
        assert_eq!(crc.value(), 0);
    }

    #[test]
    fn rejects_frames_beyond_24_bits() {
        let too_large = MAX_FRAME_SIZE.checked_add(1).expect("不溢出");
        assert_eq!(
            write_sync_frame(&vec![0; too_large]),
            Err(Error::SyncFrameTooLarge { bytes: too_large })
        );
    }
}
