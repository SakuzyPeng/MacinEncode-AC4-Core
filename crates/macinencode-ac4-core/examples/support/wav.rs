//! 例程共用的 WAV 读取。
//!
//! 支持 16、24、32 位整数 PCM 和 32 位 IEEE 浮点，以及子格式为这两种的 WAVEFORMATEXTENSIBLE。这里只校验 RIFF 结构
//! 和采样格式；声道数、采样率和声道位置由调用方按用途检查。

use std::io::Read;

/// WAV 的采样编码。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Encoding {
    Int16,
    Int24,
    Int32,
    Float32,
}

impl Encoding {
    /// 每个采样的字节数。
    pub const fn bytes(self) -> usize {
        match self {
            Self::Int16 => 2,
            Self::Int24 => 3,
            Self::Int32 | Self::Float32 => 4,
        }
    }

    /// 把小端字节转成 [-1, 1) 的 f32，多声道时保持交织顺序。整数按满幅 2^(位数 − 1) 归一化。
    pub fn decode(self, bytes: &[u8]) -> Vec<f32> {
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

/// WAV 头中读取采样所需的部分。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Wav {
    pub encoding: Encoding,
    pub channels: u16,
    pub sample_rate: u32,
    /// WAVEFORMATEXTENSIBLE 的声道掩码。其他格式没有这个字段，取 `None`。
    pub channel_mask: Option<u32>,
    /// `data` 块的字节数，是 `channels` 个采样的整数倍。
    pub data_bytes: u64,
}

/// `WAVE_FORMAT_PCM`、`WAVE_FORMAT_IEEE_FLOAT` 和 `WAVE_FORMAT_EXTENSIBLE`。
const FORMAT_PCM: u16 = 1;
const FORMAT_FLOAT: u16 = 3;
const FORMAT_EXTENSIBLE: u16 = 0xFFFE;
// 标准音频子格式 {0000xxxx-0000-0010-8000-00aa00389b71} 在 WAV 小端表示中，格式码之后的 14 字节。
const WAVE_SUBFORMAT_SUFFIX: [u8; 14] =
    [0, 0, 0, 0, 0x10, 0, 0x80, 0, 0, 0xaa, 0, 0x38, 0x9b, 0x71];

/// `fmt ` 块给出的格式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Format {
    encoding: Encoding,
    channels: u16,
    sample_rate: u32,
    channel_mask: Option<u32>,
    block_align: u16,
}

/// 读到 `data` 块开头为止，校验格式。不认识的块跳过，奇数长度的块后有一个填充字节。
pub fn read_header(reader: &mut impl Read, file_bytes: Option<u64>) -> Result<Wav, String> {
    let mut riff = [0_u8; 12];
    reader
        .read_exact(&mut riff)
        .map_err(|e| format!("RIFF header: {e}"))?;
    let (id, rest) = riff.split_at(4);
    let (size, form) = rest.split_at(4);
    if id != b"RIFF" || form != b"WAVE" {
        return Err("not a RIFF WAVE file".to_owned());
    }
    let riff_size = u32::from_le_bytes(size.try_into().map_err(|_| "RIFF size")?);
    if file_bytes.is_some_and(|bytes| u64::from(riff_size) > bytes.saturating_sub(8)) {
        return Err("RIFF extends beyond the end of the file".to_owned());
    }
    let payload_size = riff_size
        .checked_sub(4)
        .ok_or("RIFF size omits the WAVE form")?;
    let mut chunks = reader.take(u64::from(payload_size));
    let mut format = None;
    loop {
        let mut header = [0_u8; 8];
        chunks
            .read_exact(&mut header)
            .map_err(|e| format!("no data chunk: {e}"))?;
        let (id, size) = header.split_at(4);
        let size = u64::from(u32::from_le_bytes(
            size.try_into().map_err(|_| "chunk size")?,
        ));
        let padded_size = size.next_multiple_of(2);
        if padded_size > chunks.limit() {
            return Err(format!(
                "chunk extends beyond RIFF boundary: {size} bytes plus padding"
            ));
        }
        match id {
            b"fmt " => {
                // WAVEFORMATEXTENSIBLE 的固定字段占 40 字节，额外字段按块长跳过。
                let mut header = [0_u8; 40];
                let prefix_len = size.min(header.len() as u64);
                let (prefix, _) = header.split_at_mut(prefix_len as usize);
                chunks
                    .read_exact(prefix)
                    .map_err(|e| format!("fmt chunk: {e}"))?;
                format = Some(parse_format(prefix, size)?);
                skip(&mut chunks, padded_size.saturating_sub(prefix_len))?;
            }
            b"data" => {
                let format = format.ok_or("data chunk before fmt chunk")?;
                if !size.is_multiple_of(u64::from(format.block_align)) {
                    return Err(format!(
                        "data chunk of {size} bytes is not a whole number of sample frames"
                    ));
                }
                return Ok(Wav {
                    encoding: format.encoding,
                    channels: format.channels,
                    sample_rate: format.sample_rate,
                    channel_mask: format.channel_mask,
                    data_bytes: size,
                });
            }
            _ => skip(&mut chunks, padded_size)?,
        }
    }
}

pub fn skip(reader: &mut impl Read, bytes: u64) -> Result<(), String> {
    let skipped = std::io::copy(&mut reader.take(bytes), &mut std::io::sink())
        .map_err(|e| format!("chunk: {e}"))?;
    if skipped == bytes {
        Ok(())
    } else {
        Err("file ends inside a chunk".to_owned())
    }
}

/// 解析 `fmt ` 块：16、24、32 位整数或 32 位浮点，块对齐须等于声道数乘以采样字节数。
fn parse_format(body: &[u8], chunk_size: u64) -> Result<Format, String> {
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
    let mut channel_mask = None;
    if format == FORMAT_EXTENSIBLE {
        let extension_size = u16_at(16)?;
        if extension_size < 22 || u64::from(extension_size) > chunk_size.saturating_sub(18) {
            return Err("invalid WAVEFORMATEXTENSIBLE extension size".to_owned());
        }
        if u16_at(18)? > bits {
            return Err("valid bits exceed the sample container width".to_owned());
        }
        channel_mask = Some(u32_at(20)?);
        if body.get(26..40) != Some(WAVE_SUBFORMAT_SUFFIX.as_slice()) {
            return Err("unsupported WAVEFORMATEXTENSIBLE subformat GUID".to_owned());
        }
        format = u16_at(24)?;
    }
    if channels == 0 {
        return Err("fmt chunk declares no channels".to_owned());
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
    if usize::from(channels).checked_mul(encoding.bytes()) != Some(usize::from(block_align)) {
        return Err(format!(
            "block align {block_align} does not match {channels} channels of {bits} bits"
        ));
    }
    Ok(Format {
        encoding,
        channels,
        sample_rate,
        channel_mask,
        block_align,
    })
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::io::Cursor;

    pub fn basic_format(format: u16, channels: u16, rate: u32, bits: u16) -> Vec<u8> {
        let block_align = channels.saturating_mul(bits / 8);
        let mut fmt = Vec::new();
        fmt.extend(format.to_le_bytes());
        fmt.extend(channels.to_le_bytes());
        fmt.extend(rate.to_le_bytes());
        fmt.extend(rate.saturating_mul(u32::from(block_align)).to_le_bytes());
        fmt.extend(block_align.to_le_bytes());
        fmt.extend(bits.to_le_bytes());
        fmt
    }

    pub fn wav_file(format: u16, channels: u16, rate: u32, bits: u16, data: &[u8]) -> Vec<u8> {
        wav_with_format(&basic_format(format, channels, rate, bits), data)
    }

    /// 在 `fmt ` 之前插入一个奇数长度的未知块，检查填充字节。
    pub fn wav_with_format(fmt: &[u8], data: &[u8]) -> Vec<u8> {
        let mut body = Vec::new();
        body.extend(b"WAVE");
        for (id, chunk) in [
            (b"junk", b"abc".as_slice()),
            (b"fmt ", fmt),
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

    pub fn extensible_format(
        channels: u16,
        tag: u32,
        bits: u16,
        valid_bits: u16,
        mask: u32,
    ) -> Vec<u8> {
        let mut fmt = basic_format(FORMAT_EXTENSIBLE, channels, 48_000, bits);
        fmt.extend(22_u16.to_le_bytes());
        fmt.extend(valid_bits.to_le_bytes());
        fmt.extend(mask.to_le_bytes());
        fmt.extend(tag.to_le_bytes());
        fmt.extend([0, 0, 0x10, 0, 0x80, 0, 0, 0xaa, 0, 0x38, 0x9b, 0x71]);
        fmt
    }

    pub fn read(file: &[u8]) -> Result<(Wav, Vec<f32>), String> {
        let mut cursor = Cursor::new(file);
        let wav = read_header(&mut cursor, Some(file.len() as u64))?;
        let mut data = Vec::new();
        (&mut cursor)
            .take(wav.data_bytes)
            .read_to_end(&mut data)
            .map_err(|e| e.to_string())?;
        if data.len() as u64 != wav.data_bytes {
            return Err("incomplete data chunk".to_owned());
        }
        skip(&mut cursor, wav.data_bytes % 2)?;
        let samples = wav.encoding.decode(&data);
        Ok((wav, samples))
    }

    #[test]
    fn decodes_integer_and_float_samples() {
        let int16 = wav_file(1, 1, 48_000, 16, &[0x00, 0x80, 0xFF, 0x7F, 0x00, 0x00]);
        assert_eq!(
            read(&int16),
            Ok((
                Wav {
                    encoding: Encoding::Int16,
                    channels: 1,
                    sample_rate: 48_000,
                    channel_mask: None,
                    data_bytes: 6
                },
                vec![-1.0, 32_767.0 / 32_768.0, 0.0]
            ))
        );
        let int24 = wav_file(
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
        let int32 = wav_file(1, 1, 48_000, 32, &i32::MIN.to_le_bytes());
        assert_eq!(read(&int32).expect("32 位整数").1, vec![-1.0]);
        let float = wav_file(
            3,
            1,
            48_000,
            32,
            &[0.25_f32.to_le_bytes(), (-0.5_f32).to_le_bytes()].concat(),
        );
        assert_eq!(read(&float).expect("32 位浮点").1, vec![0.25, -0.5]);
    }

    #[test]
    fn keeps_multichannel_samples_interleaved() {
        let stereo = wav_file(1, 2, 44_100, 16, &[0x00, 0x40, 0x00, 0xC0]);
        let (wav, samples) = read(&stereo).expect("立体声");
        assert_eq!((wav.channels, wav.sample_rate), (2, 44_100));
        assert_eq!(samples, vec![0.5, -0.5]);
        let fmt = extensible_format(6, 3, 32, 32, 0x3F);
        let data: Vec<u8> = (0..6_u8)
            .flat_map(|channel| (f32::from(channel) / 8.0).to_le_bytes())
            .collect();
        let (wav, samples) = read(&wav_with_format(&fmt, &data)).expect("5.1 浮点");
        assert_eq!((wav.channels, wav.channel_mask), (6, Some(0x3F)));
        assert_eq!(samples, vec![0.0, 0.125, 0.25, 0.375, 0.5, 0.625]);
        assert!(
            read(&wav_file(1, 2, 48_000, 16, &[0; 6])).is_err_and(|e| e.contains("whole number"))
        );
    }

    #[test]
    fn accepts_extensible_pcm_and_float() {
        let mut fmt = extensible_format(1, 3, 32, 32, 4);
        fmt.splice(16..18, 23_u16.to_le_bytes());
        fmt.push(0); // 附加格式字段之后还有一个 RIFF 对齐字节。
        let float = wav_with_format(&fmt, &0.5_f32.to_le_bytes());
        let (wav, samples) = read(&float).expect("中置浮点");
        assert_eq!((wav.channel_mask, samples), (Some(4), vec![0.5]));
        let fmt = extensible_format(1, 1, 24, 20, 0);
        let pcm = wav_with_format(&fmt, &[0, 0, 0x40]);
        assert_eq!(read(&pcm).expect("未指定声道位置的 20 位 PCM").1, vec![0.5]);
    }

    #[test]
    fn rejects_unknown_subformats() {
        let mut fmt = extensible_format(1, 3, 32, 32, 4);
        *fmt.last_mut().expect("GUID 末字节") = 0;
        assert!(read(&wav_with_format(&fmt, &[0; 4])).is_err_and(|e| e.contains("GUID")));
    }

    #[test]
    fn validates_the_extensible_header_length_and_precision() {
        let fmt = extensible_format(1, 1, 16, 16, 4);
        for (size, available) in [(21_u16, 40), (23, 40), (22, 26)] {
            let mut prefix = fmt.get(..available).expect("测试头长度").to_vec();
            prefix.splice(16..18, size.to_le_bytes());
            assert!(
                read(&wav_with_format(&prefix, &[0; 2]))
                    .is_err_and(|e| e.contains("extension size"))
            );
        }
        let fmt = extensible_format(1, 1, 16, 17, 4);
        assert!(read(&wav_with_format(&fmt, &[0; 2])).is_err_and(|e| e.contains("valid bits")));
    }

    #[test]
    fn validates_chunk_sizes_and_odd_padding_against_riff() {
        let mut file = wav_file(1, 1, 48_000, 24, &[0; 3]);
        let mut truncated = file.clone();
        truncated.pop();
        assert!(read(&truncated).is_err_and(|e| e.contains("end of the file")));
        let declared = u32::try_from(file.len().checked_sub(9).expect("RIFF 头及填充")).unwrap();
        file.splice(4..8, declared.to_le_bytes());
        assert!(read(&file).is_err_and(|e| e.contains("RIFF boundary")));

        let mut file = wav_file(1, 1, 48_000, 16, &[0; 2]);
        let index = file
            .windows(4)
            .position(|tag| tag == b"fmt ")
            .expect("fmt 块");
        file.splice(
            index.checked_add(4).unwrap()..index.checked_add(8).unwrap(),
            u32::MAX.to_le_bytes(),
        );
        assert!(read(&file).is_err_and(|e| e.contains("RIFF boundary")));
        file.splice(4..8, 4_u32.to_le_bytes());
        assert!(read(&file).is_err_and(|e| e.contains("no data chunk")));
        file.splice(4..8, 3_u32.to_le_bytes());
        assert!(read(&file).is_err_and(|e| e.contains("RIFF size")));
    }

    #[test]
    fn rejects_unsupported_formats() {
        assert!(
            read(&wav_file(1, 1, 48_000, 8, &[0; 2])).is_err_and(|e| e.contains("unsupported"))
        );
        assert!(
            read(&wav_file(1, 1, 48_000, 16, &[0; 3])).is_err_and(|e| e.contains("whole number"))
        );
        assert!(
            read(&wav_file(1, 0, 48_000, 16, &[0; 2])).is_err_and(|e| e.contains("no channels"))
        );
        let mut fmt = basic_format(1, 2, 48_000, 16);
        fmt.splice(12..14, 2_u16.to_le_bytes());
        assert!(read(&wav_with_format(&fmt, &[0; 4])).is_err_and(|e| e.contains("block align")));
        assert!(read(b"RIFF\0\0\0\0AVI ").is_err_and(|e| e.contains("RIFF WAVE")));
    }
}
