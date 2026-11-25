//! 例程共用的 WAV 读取。
//!
//! 支持 RIFF/WAVE 和 RF64/WAVE，采样可为 16、24、32 位整数 PCM 或 32 位 IEEE 浮点，可用 WAVEFORMATEXTENSIBLE。
//! 声道数、采样率和声道位置由调用方按用途检查。

use std::collections::{HashMap, VecDeque};
use std::io::{self, Read};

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

    /// 以 f64 精确归一化整数，浮点采样保留原值。调用方选择输出精度，多声道保持交织顺序。
    pub fn decode<T>(self, bytes: &[u8], convert: impl Fn(f64) -> T) -> Vec<T> {
        match self {
            Self::Int16 => bytes
                .as_chunks::<2>()
                .0
                .iter()
                .map(|&sample| convert(f64::from(i16::from_le_bytes(sample)) / 32_768.0))
                .collect(),
            Self::Int24 => bytes
                .as_chunks::<3>()
                .0
                .iter()
                .map(|&[low, middle, high]| {
                    // 放在 i32 的高 24 位再算术右移，完成符号扩展。
                    let value = i32::from_le_bytes([0, low, middle, high]).wrapping_shr(8);
                    convert(f64::from(value) / 8_388_608.0)
                })
                .collect(),
            Self::Int32 => bytes
                .as_chunks::<4>()
                .0
                .iter()
                .map(|&sample| convert(f64::from(i32::from_le_bytes(sample)) / 2_147_483_648.0))
                .collect(),
            Self::Float32 => bytes
                .as_chunks::<4>()
                .0
                .iter()
                .map(|&sample| convert(f64::from(f32::from_le_bytes(sample))))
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

fn read_bytes<const N: usize>(reader: &mut impl Read) -> io::Result<[u8; N]> {
    let mut bytes = [0; N];
    reader.read_exact(&mut bytes)?;
    Ok(bytes)
}

fn chunk_header(reader: &mut impl Read) -> io::Result<([u8; 4], u32)> {
    Ok((read_bytes(reader)?, u32::from_le_bytes(read_bytes(reader)?)))
}

fn riff_payload(riff_size: u64, file_bytes: Option<u64>) -> Result<u64, String> {
    let end = riff_size.checked_add(8).ok_or("RIFF size overflows")?;
    if file_bytes.is_some_and(|bytes| end > bytes) {
        return Err("RIFF extends beyond the end of the file".to_owned());
    }
    riff_size
        .checked_sub(4)
        .ok_or_else(|| "RIFF size omits the WAVE form".to_owned())
}

/// EBU Tech 3306 v1.1 §3.4、附录 A.2。只有 32 位长度为 0xFFFFFFFF 时才使用对应的 64 位长度。
#[derive(Debug, Default)]
struct Rf64Sizes {
    data: u64,
    table: HashMap<[u8; 4], VecDeque<u64>>,
}

impl Rf64Sizes {
    fn read(
        reader: &mut impl Read,
        short_riff: u32,
        file_bytes: Option<u64>,
    ) -> Result<(u64, Self), String> {
        let error = |e: io::Error| format!("ds64 chunk: {e}");
        let (id, size) = chunk_header(reader).map_err(error)?;
        if &id != b"ds64" || size < 28 {
            return Err("RF64 requires a leading ds64 chunk of at least 28 bytes".to_owned());
        }
        let mut body = reader.take(u64::from(size));
        let long_riff = u64::from_le_bytes(read_bytes(&mut body).map_err(error)?);
        let riff_size = if short_riff == u32::MAX {
            long_riff
        } else {
            u64::from(short_riff)
        };
        let padded_size = u64::from(size).next_multiple_of(2);
        let remaining = riff_payload(riff_size, file_bytes)?
            .checked_sub(8)
            .and_then(|bytes| bytes.checked_sub(padded_size))
            .ok_or("ds64 chunk extends beyond RIFF boundary")?;
        let data = u64::from_le_bytes(read_bytes(&mut body).map_err(error)?);
        let _sample_count = read_bytes::<8>(&mut body).map_err(error)?;
        let count = u32::from_le_bytes(read_bytes(&mut body).map_err(error)?);
        if u64::from(count) > body.limit() / 12 {
            return Err("ds64 size table extends beyond the chunk".to_owned());
        }
        let mut sizes = Self {
            data,
            ..Self::default()
        };
        for _ in 0..count {
            let id = read_bytes(&mut body).map_err(error)?;
            let bytes = u64::from_le_bytes(read_bytes(&mut body).map_err(error)?);
            sizes.table.entry(id).or_default().push_back(bytes);
        }
        let reserved = body.limit();
        skip(&mut body, reserved)?;
        skip(reader, u64::from(size % 2))?;
        Ok((remaining, sizes))
    }

    fn resolve(&mut self, id: [u8; 4]) -> Result<u64, String> {
        if &id == b"data" {
            return Ok(self.data);
        }
        self.table
            .get_mut(&id)
            .and_then(VecDeque::pop_front)
            .ok_or_else(|| {
                format!(
                    "missing ds64 size for chunk {:?}",
                    String::from_utf8_lossy(&id)
                )
            })
    }
}

/// 读到 `data` 块开头为止，校验格式。不认识的块跳过，奇数长度的块后有一个填充字节。
pub fn read_header(reader: &mut impl Read, file_bytes: Option<u64>) -> Result<Wav, String> {
    let error = |e: io::Error| format!("RIFF header: {e}");
    let (id, size) = chunk_header(reader).map_err(error)?;
    let form = read_bytes::<4>(reader).map_err(error)?;
    let (payload_size, mut rf64) = match (&id, &form) {
        (b"RIFF", b"WAVE") => (riff_payload(u64::from(size), file_bytes)?, None),
        (b"RF64", b"WAVE") => {
            let (remaining, sizes) = Rf64Sizes::read(reader, size, file_bytes)?;
            (remaining, Some(sizes))
        }
        _ => return Err("expected RIFF WAVE or RF64 WAVE".to_owned()),
    };
    let mut chunks = reader.take(payload_size);
    let mut format = None;
    loop {
        let (id, size) = chunk_header(&mut chunks).map_err(|e| format!("no data chunk: {e}"))?;
        let size = match (&mut rf64, size) {
            (Some(sizes), u32::MAX) => sizes.resolve(id)?,
            _ => u64::from(size),
        };
        let padded_size = size
            .checked_next_multiple_of(2)
            .ok_or("chunk padding overflows")?;
        if padded_size > chunks.limit() {
            return Err(format!(
                "chunk extends beyond RIFF boundary: {size} bytes plus padding"
            ));
        }
        match &id {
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
        let samples = wav.encoding.decode(&data, |sample| sample as f32);
        Ok((wav, samples))
    }

    /// 一帧 5.1 PCM，以 Dolby Reference Player 的 RF64、ds64 和扩展格式头布局写出。
    fn rf64_file(extra: &[([u8; 4], &[u8])]) -> Vec<u8> {
        let mut file = b"RF64\xff\xff\xff\xffWAVEds64".to_vec();
        let count = u32::try_from(extra.len()).unwrap();
        let size = count.checked_mul(12).unwrap().checked_add(28).unwrap();
        file.extend(size.to_le_bytes());
        file.extend(0_u64.to_le_bytes()); // riffSize 最后回填。
        file.extend(12_u64.to_le_bytes());
        file.extend(1_u64.to_le_bytes());
        file.extend(count.to_le_bytes());
        for &(id, bytes) in extra {
            file.extend(id);
            file.extend((bytes.len() as u64).to_le_bytes());
        }
        for &(id, bytes) in extra {
            file.extend(id);
            file.extend(u32::MAX.to_le_bytes());
            file.extend(bytes);
            if bytes.len() % 2 == 1 {
                file.push(0);
            }
        }
        let fmt = extensible_format(6, 1, 16, 16, 0);
        file.extend(b"fmt ");
        file.extend((fmt.len() as u32).to_le_bytes());
        file.extend(fmt);
        file.extend(b"data");
        file.extend(u32::MAX.to_le_bytes());
        file.extend(
            [0_i16, 0, 16384, 0, 0, 0]
                .into_iter()
                .flat_map(i16::to_le_bytes),
        );
        let riff_size = (file.len() as u64).checked_sub(8).unwrap();
        file.splice(20..28, riff_size.to_le_bytes());
        file
    }

    #[test]
    fn reads_rf64_data_and_repeated_table_entries_with_padding() {
        for extra in [&[][..], &[(*b"JUNK", &b"a"[..]), (*b"JUNK", &b"abc"[..])]] {
            let (wav, samples) = read(&rf64_file(extra)).expect("参考播放器的 RF64 格式");
            assert_eq!(
                (wav.channels, wav.sample_rate, wav.data_bytes),
                (6, 48_000, 12)
            );
            assert_eq!(samples, vec![0.0, 0.0, 0.5, 0.0, 0.0, 0.0]);
        }
    }

    #[test]
    fn rf64_uses_inline_sizes_and_preserves_64_bit_lengths() {
        let mut file = rf64_file(&[]);
        let data_size_at = file.windows(4).position(|id| id == b"data").unwrap() + 4;
        let riff_size = (file.len() as u32).checked_sub(8).unwrap();
        file.splice(4..8, riff_size.to_le_bytes());
        file.splice(20..36, [0; 16]); // 有字面长度时忽略 ds64 中的值。
        file.splice(data_size_at..data_size_at + 4, 12_u32.to_le_bytes());
        assert_eq!(read(&file).unwrap().0.data_bytes, 12);

        let mut file = rf64_file(&[]);
        file.truncate(file.len().checked_sub(12).unwrap());
        let size = 12_u64 << 30;
        let file_bytes = (file.len() as u64).checked_add(size).unwrap();
        file.splice(20..28, file_bytes.checked_sub(8).unwrap().to_le_bytes());
        file.splice(28..36, size.to_le_bytes());
        let wav = read_header(&mut Cursor::new(file), Some(file_bytes)).expect("64 位音频长度");
        assert_eq!(wav.data_bytes, size);
    }

    #[test]
    fn rejects_invalid_rf64_lengths_and_missing_overrides() {
        let bad = |range: std::ops::Range<usize>, bytes: &[u8]| {
            let mut file = rf64_file(&[]);
            file.splice(range, bytes.iter().copied());
            read(&file).unwrap_err()
        };
        assert!(bad(12..16, b"JUNK").contains("leading ds64"));
        assert!(bad(16..20, &27_u32.to_le_bytes()).contains("28 bytes"));
        assert!(bad(20..28, &30_u64.to_le_bytes()).contains("RIFF boundary"));
        assert!(bad(20..28, &u64::MAX.to_le_bytes()).contains("overflows"));
        assert!(bad(28..36, &14_u64.to_le_bytes()).contains("RIFF boundary"));
        assert!(bad(28..36, &u64::MAX.to_le_bytes()).contains("padding overflows"));
        assert!(bad(44..48, &u32::MAX.to_le_bytes()).contains("size table"));
        let mut file = rf64_file(&[(*b"JUNK", b"abc")]);
        file.splice(48..52, *b"xxxx");
        assert!(read(&file).unwrap_err().contains("missing ds64 size"));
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
