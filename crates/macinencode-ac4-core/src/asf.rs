//! ASF 长帧谱数据的量化与熵编码（`TS103190-1:v1.4.1:4.2.8`、`TS103190-1:v1.4.1:5.1.2`、
//! `TS103190-1:v1.4.1:5.1.3`）。
//!
//! 输入是希望解码器在 `TS103190-1:v1.4.1:5.1.3.2` 中重建出的 `scaled_spec`：一个长帧的 2048 条谱线，
//! 随后送入 IMDCT（`TS103190-1:v1.4.1:5.5.2`）。M1 在一个长块内对所有频带使用同一个比例因子
//! （ADR-0003 第 7 条）。下列取舍都是工程选择，不含感知模型：
//!
//! - 量化：每条谱线取与 `|x| / g` 最近的重建幅值 `|q|^(4/3)`，其中 `g = 2^((sf − 100) / 4)`。
//!   两个重建幅值一样近时取较小的 `|q|`。
//! - `max_sfb`：取到最后一个含非零量化值的频带。量化后全为零时，结果等于 [`LongFrameSpectrum::zero`]。
//! - 分段：用动态规划使 `asf_section_data()` 与 `asf_spectral_data()` 的总位数最少。位数相同时，
//!   末段取较短的，再取码本号较小的，结果只取决于输入。
//!
//! 比例因子统一，所以第一个传输的比例因子就是 `reference_scale_factor`，其后的差分都是 0。

use crate::bits::BitWriter;
use crate::error::{Error, Result};
use crate::frame::LongFrameSpectrum;
use crate::tables::{SCALEFAC_CODES, SFB_OFFSETS, SPECTRUM_CODEBOOKS, SpectrumCodebook};

/// 长帧的谱线数：变换长度等于帧长 2048（`TS103190-1:v1.4.1:4.3.6.1.4`）。
const LINES: usize = 2048;

/// 量化值绝对值的上限（`TS103190-1:v1.4.1:5.1.3.1`）。
const MAX_MAGNITUDE: u16 = 8191;

/// 块自适应试验的峰值量化目标。ASF 本身仍允许量化到 8191。
const BLOCK_PEAK_TARGET: u16 = 128;
/// 步长为 1 个 ASF 幅度单位。对微弱块停止继续细化的工程选择。
const BLOCK_SCALE_FLOOR: u8 = 100;

/// 码本号 0–11（`TS103190-1:v1.4.1:4.3.6.3.1`）。码本 0 表示频带内谱线全为零，不传谱数据。
const CODEBOOK_COUNT: usize = 12;

/// 用扩展码表示大幅值的码本（`TS103190-1:v1.4.1:4.2.8.4`）。
const ESCAPE_CODEBOOK: u8 = 11;

/// 码本 11 中的预备幅值 16 表示其后有扩展码（`TS103190-1:v1.4.1:5.1.2.2`）。
const ESCAPE_MAGNITUDE: u16 = 16;

/// 扩展码中 `ext_val` 占 `N_ext + 4` 位（`TS103190-1:v1.4.1:5.1.2.2` Pseudocode 20）。
const ESCAPE_BASE_BITS: u32 = 4;

/// `sect_cb` 占 4 位（`TS103190-1:v1.4.1:4.2.8.3`）。
const SECT_CB_BITS: u32 = 4;

/// 长帧的 `get_transf_length()` 返回 4，所以 `n_sect_bits = 5`、`sect_esc_val = 31`
/// （`TS103190-1:v1.4.1:4.3.6.1.4`、`TS103190-1:v1.4.1:4.3.6.3.2`）。
const SECT_LEN_BITS: u32 = 5;
const SECT_ESC_VAL: usize = 31;

/// 比例因子差分的码字序号是差分加 60（`TS103190-1:v1.4.1:5.1.3.2`）。
const SCALEFAC_INDEX_OFFSET: usize = 60;

/// 编码结果的写入上限。整帧用码本 11、每对谱线都取最长码字和最长扩展码时仍放得下，见测试。
const PAYLOAD_LIMIT_BYTES: usize = 8192;

/// 一个频带分别用码本 0–11 编码的谱数据，放不下时为 None。
type BandEncodings = [Option<BitWriter>; CODEBOOK_COUNT];

impl LongFrameSpectrum {
    /// 用统一的比例因子量化一个长帧的谱线，并做 Huffman 编码（ADR-0003 第 4、7 条）。
    ///
    /// `lines` 是希望解码器重建出的 `scaled_spec`（`TS103190-1:v1.4.1:5.1.3.2`）。所有频带都用比例因子
    /// `scale_factor`，量化步长为 `2^((scale_factor − 100) / 4)`。量化与分段的取舍见模块说明。
    ///
    /// # Errors
    ///
    /// - 谱线不是有限值：[`Error::NonFiniteSpectralLine`]。
    /// - 量化值的绝对值会超过 8191：[`Error::QuantizedLineOutOfRange`]。这里不会自动改用更粗的量化，
    ///   与 ADR-0003 第 7 条处理帧长上限的方式一致；需要时由调用方换用更大的 `scale_factor`。
    pub fn quantize(lines: &[f64; LINES], scale_factor: u8) -> Result<Self> {
        let quantized = quantize_lines(lines, scale_factor)?;
        encode(&quantized, scale_factor)
    }
}

/// 在允许的比例因子内，选取使峰值量化到目标范围的最小值。若到达上限仍高于目标，
/// 使用上限，实际谱线的可表示性与帧长仍由原有量化器和写帧器检查。
pub(crate) fn block_scale_factor(lines: &[f64; LINES], ceiling: u8) -> u8 {
    let peak = lines.iter().map(|value| value.abs()).fold(0.0, f64::max);
    if peak == 0.0 {
        return ceiling;
    }
    let lower_level = reconstruct(BLOCK_PEAK_TARGET);
    let upper_level = reconstruct(BLOCK_PEAK_TARGET + 1);
    let mut low = BLOCK_SCALE_FLOOR.min(ceiling);
    let mut high = ceiling;
    while low < high {
        let mid = low.midpoint(high);
        let value = peak / scale_factor_gain(mid);
        // 与 quantize_line 的最近重建幅值规则一致，恰落在中点时取较小幅值。
        if value - lower_level > upper_level - value {
            low = mid.saturating_add(1);
        } else {
            high = mid;
        }
    }
    low
}

/// 比例因子 `sf` 的增益 `2^((sf − 100) / 4)`，即量化步长（`TS103190-1:v1.4.1:5.1.3.2`）。
fn scale_factor_gain(scale_factor: u8) -> f64 {
    libm::exp2((f64::from(scale_factor) - 100.0) * 0.25)
}

/// 重建幅值 `|q|^(4/3)`（`TS103190-1:v1.4.1:5.1.3.2`）。
fn reconstruct(magnitude: u16) -> f64 {
    // 多次试编会重复请求同一幅值。保留上限外相邻一级，以便和最大合法值比较。
    // 逐项调用原有确定性公式，进程内共用约 64 KiB，不生成文件。
    fn value(n: u16) -> f64 {
        let x = f64::from(n);
        x * libm::cbrt(x)
    }
    static LEVELS: std::sync::LazyLock<Box<[f64]>> =
        std::sync::LazyLock::new(|| (0..=MAX_MAGNITUDE + 1).map(value).collect());
    LEVELS
        .get(usize::from(magnitude))
        .copied()
        .unwrap_or_else(|| value(magnitude))
}

/// 逐条量化。出错时报告第一条出错的谱线。
pub(crate) fn quantize_lines(lines: &[f64; LINES], scale_factor: u8) -> Result<[i16; LINES]> {
    let gain = scale_factor_gain(scale_factor);
    let mut quantized = [0_i16; LINES];
    for (line, (value, slot)) in lines.iter().zip(quantized.iter_mut()).enumerate() {
        *slot = quantize_line(*value, gain, line, scale_factor)?;
    }
    Ok(quantized)
}

/// 按写入码流的整数和比例因子重建谱线（`TS103190-1:v1.4.1:5.1.3.1`、`TS103190-1:v1.4.1:5.1.3.2`）。
pub(crate) fn reconstruct_lines(quantized: &[i16; LINES], scale_factor: u8) -> [f64; LINES] {
    let gain = scale_factor_gain(scale_factor);
    quantized.map(|q| reconstruct(q.unsigned_abs()).copysign(f64::from(q)) * gain)
}

/// 取与 `|value| / gain` 最近的重建幅值，返回带符号的量化值。
fn quantize_line(value: f64, gain: f64, line: usize, scale_factor: u8) -> Result<i16> {
    if !value.is_finite() {
        return Err(Error::NonFiniteSpectralLine { line });
    }
    let out_of_range = Error::QuantizedLineOutOfRange { line, scale_factor };
    let target = value.abs() / gain;
    // 最近的重建幅值是 (|x| / g)^(3/4) 的下取整或上取整。
    if target <= 0.5 {
        return Ok(0);
    }
    // sqrt(x * sqrt(x)) 只用于找邻近整数，最终按原式比较精确的两个重建幅值。
    let estimate = libm::sqrt(target * libm::sqrt(target));
    if estimate >= f64::from(MAX_MAGNITUDE) + 1.0 {
        return Err(out_of_range);
    }
    // estimate 在 [0, 8192) 内，转换就是下取整。
    let lower = estimate as u16;
    let upper = lower.checked_add(1).ok_or(out_of_range)?;
    let magnitude = if target - reconstruct(lower) > reconstruct(upper) - target {
        upper
    } else {
        lower
    };
    if magnitude > MAX_MAGNITUDE {
        return Err(out_of_range);
    }
    let magnitude = i16::try_from(magnitude).map_err(|_| out_of_range)?;
    if value.is_sign_negative() {
        magnitude.checked_neg().ok_or(out_of_range)
    } else {
        Ok(magnitude)
    }
}

/// 按表 B.4 把谱线切成频带。偏移是 0 到 2048 的严格递增序列，见 `tables` 的测试。
fn band_slices(quantized: &[i16; LINES]) -> Vec<&[i16]> {
    SFB_OFFSETS
        .windows(2)
        .filter_map(|pair| match *pair {
            [start, end] => quantized.get(usize::from(start)..usize::from(end)),
            _ => None,
        })
        .collect()
}

/// 编码量化后的谱线。
pub(crate) fn encode(quantized: &[i16; LINES], scale_factor: u8) -> Result<LongFrameSpectrum> {
    let bands = band_slices(quantized);
    let Some(last) = bands.iter().rposition(|band| has_data(band)) else {
        return Ok(LongFrameSpectrum::zero(scale_factor));
    };
    let max_sfb = last.saturating_add(1);
    let encodings = bands
        .iter()
        .take(max_sfb)
        .map(|band| band_encodings(band))
        .collect::<Result<Vec<_>>>()?;
    // 码本 11 能表示 8191 以内的任何幅值，所以总能找到分段；找不到说明有频带无法表示。
    let sections = choose_sections(&encodings).ok_or(Error::QuantizedLineOutOfRange {
        line: largest_line(quantized),
        scale_factor,
    })?;

    let mut sections_and_lines = BitWriter::new(PAYLOAD_LIMIT_BYTES)?;
    for section in &sections {
        write_section_header(
            &mut sections_and_lines,
            section.codebook,
            section.bands.len(),
        )?;
    }
    for band in sections.iter().flat_map(|section| &section.bands) {
        sections_and_lines.append(band)?;
    }

    // 有非零谱线的频带都传比例因子：第一个取 reference_scale_factor，其后各写一个差分
    // （`TS103190-1:v1.4.1:4.2.8.5`、Pseudocode 21）。这些频带的码本都不是 0。
    let transmitted = bands
        .iter()
        .take(max_sfb)
        .filter(|band| has_data(band))
        .count();
    let (length, code) = SCALEFAC_CODES[SCALEFAC_INDEX_OFFSET];
    let mut scale_factor_deltas = BitWriter::new(PAYLOAD_LIMIT_BYTES)?;
    for _ in 1..transmitted {
        scale_factor_deltas.write_bits(u64::from(code), u32::from(length))?;
    }

    let max_sfb = u8::try_from(max_sfb).map_err(|_| Error::ValueTooWide {
        value: u64::try_from(max_sfb).unwrap_or(u64::MAX),
        width: 6,
    })?;
    Ok(LongFrameSpectrum::from_coded(
        max_sfb,
        scale_factor,
        sections_and_lines,
        scale_factor_deltas,
    ))
}

/// 频带内是否有非零量化值。
fn has_data(band: &[i16]) -> bool {
    band.iter().any(|&value| value != 0)
}

/// 绝对值最大的量化值所在的谱线。
fn largest_line(quantized: &[i16; LINES]) -> usize {
    quantized
        .iter()
        .enumerate()
        .max_by_key(|(_, value)| value.unsigned_abs())
        .map_or(0, |(line, _)| line)
}

/// 一个频带分别用码本 0–11 编码的结果。码本 0 只能用于全零频带，没有谱数据。
fn band_encodings(values: &[i16]) -> Result<BandEncodings> {
    let mut encodings: BandEncodings = [const { None }; CODEBOOK_COUNT];
    let mut slots = encodings.iter_mut();
    if let Some(slot) = slots.next()
        && values.iter().all(|&value| value == 0)
    {
        *slot = Some(BitWriter::empty());
    }
    for (slot, book) in slots.zip(&SPECTRUM_CODEBOOKS) {
        *slot = encode_band(book, values)?;
    }
    Ok(encodings)
}

/// 用码本 `book` 编码一个频带（`TS103190-1:v1.4.1:4.2.8.4`、`TS103190-1:v1.4.1:5.1.2.2`）。
///
/// 每 `CB_DIM` 条谱线一个码字。无符号码本在码字之后为每条非零谱线写一个符号位，1 表示负；码本 11 随后再为
/// 幅值 16 及以上的谱线依次写扩展码。码本放不下时返回 None。
fn encode_band(book: &SpectrumCodebook, values: &[i16]) -> Result<Option<BitWriter>> {
    let mut w = BitWriter::new(PAYLOAD_LIMIT_BYTES)?;
    for tuple in values.chunks(usize::from(book.dim)) {
        let Some((length, code)) = codeword(book, tuple) else {
            return Ok(None);
        };
        w.write_bits(u64::from(code), u32::from(length))?;
        if book.unsigned {
            for &value in tuple.iter().filter(|&&value| value != 0) {
                w.write_bool(value < 0)?;
            }
        }
        if book.number == ESCAPE_CODEBOOK {
            let escaped = tuple
                .iter()
                .map(|value| value.unsigned_abs())
                .filter(|&magnitude| magnitude >= ESCAPE_MAGNITUDE);
            for magnitude in escaped {
                write_escape(&mut w, magnitude)?;
            }
        }
    }
    Ok(Some(w))
}

/// 一组谱线的（码长, 码字）。码字序号是各谱线的数位按 `cb_mod` 进制排列的值，即 Pseudocode 19 的逆运算。
fn codeword(book: &SpectrumCodebook, tuple: &[i16]) -> Option<(u8, u32)> {
    if tuple.len() != usize::from(book.dim) {
        return None;
    }
    let index = tuple.iter().try_fold(0_usize, |index, &value| {
        index
            .checked_mul(usize::from(book.modulus))?
            .checked_add(digit(book, value)?)
    })?;
    book.codes.get(index).copied()
}

/// 谱线在码字序号中的数位 `quant_spec + cb_off`。无符号码本取幅值，码本 11 的幅值到 16 为止。超出码本时返回 None。
fn digit(book: &SpectrumCodebook, value: i16) -> Option<usize> {
    let digit = if book.unsigned {
        let magnitude = value.unsigned_abs();
        if book.number == ESCAPE_CODEBOOK {
            magnitude.min(ESCAPE_MAGNITUDE)
        } else {
            magnitude
        }
    } else {
        u16::try_from(i32::from(value).checked_add(i32::from(book.offset))?).ok()?
    };
    (digit < u16::from(book.modulus)).then_some(usize::from(digit))
}

/// 码本 11 的扩展码（`TS103190-1:v1.4.1:5.1.2.2` Pseudocode 20）。
///
/// 幅值 m 满足 `2^(N_ext + 4) ≤ m < 2^(N_ext + 5)`：先写 `N_ext` 个 1 和一个 0，再用 `N_ext + 4` 位写
/// `m − 2^(N_ext + 4)`。`magnitude` 须在 16–8191 内。
fn write_escape(w: &mut BitWriter, magnitude: u16) -> Result<()> {
    // 幅值不小于 16 时，ilog2 就是 N_ext + 4。
    let value_bits = magnitude.checked_ilog2().unwrap_or(0);
    for _ in ESCAPE_BASE_BITS..value_bits {
        w.write_bool(true)?;
    }
    w.write_bool(false)?;
    let base = 1_u16.checked_shl(value_bits).unwrap_or(0);
    w.write_bits(u64::from(magnitude.saturating_sub(base)), value_bits)
}

/// 一个分段：码本号与段内各频带的谱数据。
#[derive(Debug)]
struct Section<'a> {
    codebook: u8,
    bands: Vec<&'a BitWriter>,
}

/// 选出使 `asf_section_data()` 与 `asf_spectral_data()` 总位数最少的分段（工程选择）。
///
/// `best[end]` 记录前 `end` 个频带的最少位数，以及取得它时末段的起点和码本。有频带不能用任何码本表示时返回 None。
fn choose_sections(encodings: &[BandEncodings]) -> Option<Vec<Section<'_>>> {
    let mut best: Vec<Option<(usize, usize, usize)>> =
        Vec::with_capacity(encodings.len().saturating_add(1));
    best.push(Some((0, 0, 0)));
    for end in 1..=encodings.len() {
        // runs[codebook]：频带 start..end 都用该码本时的谱数据位数。
        let mut runs = [Some(0_usize); CODEBOOK_COUNT];
        let mut tail: Option<(usize, usize, usize)> = None;
        for (start, band) in encodings.iter().enumerate().take(end).rev() {
            let prefix = best.get(start).copied().flatten();
            for (codebook, run) in runs.iter_mut().enumerate() {
                let encoding = band.get(codebook).and_then(Option::as_ref);
                *run = run
                    .zip(encoding)
                    .map(|(bits, encoding)| bits.saturating_add(encoding.bit_len()));
                let (Some((prefix_bits, _, _)), Some(run_bits)) = (prefix, *run) else {
                    continue;
                };
                let bits = prefix_bits
                    .saturating_add(section_header_bits(end.saturating_sub(start)))
                    .saturating_add(run_bits);
                if tail.is_none_or(|(tail_bits, _, _)| bits < tail_bits) {
                    tail = Some((bits, start, codebook));
                }
            }
        }
        best.push(tail);
    }

    let mut sections = Vec::new();
    let mut end = encodings.len();
    while end > 0 {
        let (_, start, codebook) = best.get(end).copied().flatten()?;
        let bands = encodings
            .get(start..end)?
            .iter()
            .map(|band| band.get(codebook)?.as_ref())
            .collect::<Option<Vec<_>>>()?;
        sections.push(Section {
            codebook: u8::try_from(codebook).ok()?,
            bands,
        });
        end = start;
    }
    sections.reverse();
    Some(sections)
}

/// 含 `bands` 个频带的分段在 `asf_section_data()` 中的位数：4 位码本号，加上若干个 5 位的 `sect_len_incr`。
fn section_header_bits(bands: usize) -> usize {
    let increments = bands
        .saturating_sub(1)
        .checked_div(SECT_ESC_VAL)
        .map_or(1, |escapes| escapes.saturating_add(1));
    let cb_bits = usize::try_from(SECT_CB_BITS).unwrap_or(usize::MAX);
    let len_bits = usize::try_from(SECT_LEN_BITS).unwrap_or(usize::MAX);
    cb_bits.saturating_add(len_bits.saturating_mul(increments))
}

/// 写一个分段的 `sect_cb` 和 `sect_len_incr`（`TS103190-1:v1.4.1:4.2.8.3`）。
///
/// `sect_len` 从 1 起算：先写若干个转义值 31，再写余下的增量。
fn write_section_header(w: &mut BitWriter, codebook: u8, bands: usize) -> Result<()> {
    w.write_bits(u64::from(codebook), SECT_CB_BITS)?;
    let escape = u64::try_from(SECT_ESC_VAL).unwrap_or(u64::MAX);
    let mut remaining = bands.saturating_sub(1);
    while remaining >= SECT_ESC_VAL {
        w.write_bits(escape, SECT_LEN_BITS)?;
        remaining = remaining.saturating_sub(SECT_ESC_VAL);
    }
    w.write_bits(u64::try_from(remaining).unwrap_or(u64::MAX), SECT_LEN_BITS)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::frame::{FIVE_ONE_CHANNELS, SequenceCounter, write_five_one_frame, write_raw_frame};
    use crate::tables::NUM_SFB;

    /// 重建索引 13 时序探针的 ASF 分段。连续非零带共用码本 11，连续零带共用码本 0。
    #[cfg(feature = "ajoc-tables")]
    pub(crate) fn timing_probe_spectrum(
        lines: &[f64; LINES],
        scale: u8,
    ) -> Result<LongFrameSpectrum> {
        let quantized = quantize_lines(lines, scale)?;
        let mut bands = band_slices(&quantized);
        let Some(last) = bands.iter().rposition(|band| has_data(band)) else {
            return Ok(LongFrameSpectrum::zero(scale));
        };
        bands.truncate(last.saturating_add(1));

        let mut coded = BitWriter::new(PAYLOAD_LIMIT_BYTES)?;
        for run in bands.chunk_by(|left, right| has_data(left) == has_data(right)) {
            let book = if run.first().is_some_and(|band| has_data(band)) {
                ESCAPE_CODEBOOK
            } else {
                0
            };
            write_section_header(&mut coded, book, run.len())?;
        }
        let escape = SPECTRUM_CODEBOOKS.last().expect("码本 11");
        let (length, code) = SCALEFAC_CODES[SCALEFAC_INDEX_OFFSET];
        let mut deltas = BitWriter::new(PAYLOAD_LIMIT_BYTES)?;
        for (index, band) in bands.iter().filter(|band| has_data(band)).enumerate() {
            coded.append(&encode_band(escape, band)?.expect("码本 11 覆盖量化范围"))?;
            if index > 0 {
                deltas.write_bits(u64::from(code), u32::from(length))?;
            }
        }
        Ok(LongFrameSpectrum::from_coded(
            u8::try_from(bands.len()).expect("长帧至多 63 带"),
            scale,
            coded,
            deltas,
        ))
    }

    fn add(left: usize, right: usize) -> usize {
        left.checked_add(right).expect("不溢出")
    }

    fn sub(left: usize, right: usize) -> usize {
        left.checked_sub(right).expect("不下溢")
    }

    /// 高位在前的读位器，只用于结构一致性检查。
    pub(crate) struct Reader<'a> {
        bytes: &'a [u8],
        position: usize,
    }

    impl<'a> Reader<'a> {
        pub(crate) const fn new(bytes: &'a [u8]) -> Self {
            Self { bytes, position: 0 }
        }

        /// 已读的位数。
        #[cfg(feature = "ajoc-tables")]
        pub(crate) const fn tell(&self) -> usize {
            self.position
        }

        fn bit(&mut self) -> bool {
            let byte = self
                .position
                .checked_div(8)
                .and_then(|index| self.bytes.get(index))
                .copied()
                .expect("读取越过数据末尾");
            let offset = self.position.checked_rem(8).expect("除数非零");
            let shift = u32::try_from(sub(7, offset)).expect("移位量小于 8");
            self.position = add(self.position, 1);
            byte.checked_shr(shift).expect("移位量小于 8") & 1 == 1
        }

        pub(crate) fn bits(&mut self, width: u32) -> u64 {
            (0..width).fold(0, |value, _| {
                value
                    .checked_mul(2)
                    .and_then(|value| value.checked_add(u64::from(self.bit())))
                    .expect("不溢出")
            })
        }

        pub(crate) fn size(&mut self, width: u32) -> usize {
            usize::try_from(self.bits(width)).expect("不溢出")
        }

        /// `variable_bits(n_bits)`（`TS103190-1:v1.4.1:4.2.2` 表 3）。
        pub(crate) fn variable_bits(&mut self, n_bits: u32) -> u64 {
            let mut value = 0_u64;
            loop {
                value = value.checked_add(self.bits(n_bits)).expect("不溢出");
                if !self.bit() {
                    return value;
                }
                value = value
                    .checked_add(1)
                    .and_then(|value| value.checked_shl(n_bits))
                    .expect("不溢出");
            }
        }

        /// 读过对齐位，它们都应为 0。
        pub(crate) fn align(&mut self) {
            while !self.position.is_multiple_of(8) {
                assert!(!self.bit(), "对齐位应为 0");
            }
        }

        pub(crate) fn byte_position(&self) -> usize {
            self.position.checked_div(8).expect("除数非零")
        }
    }

    fn bit_string(w: &BitWriter) -> String {
        let mut padded = w.clone();
        padded.byte_align();
        let bytes = padded.finish().expect("已对齐");
        let mut reader = Reader::new(&bytes);
        (0..w.bit_len())
            .map(|_| if reader.bit() { '1' } else { '0' })
            .collect()
    }

    /// 读一个码字，返回它在码本中的序号。
    pub(crate) fn read_codeword(reader: &mut Reader<'_>, codes: &[(u8, u32)]) -> usize {
        let mut length = 0_u8;
        let mut code = 0_u32;
        loop {
            code = code
                .checked_mul(2)
                .and_then(|code| code.checked_add(u32::from(reader.bit())))
                .expect("码字不超过 32 位");
            length = length.checked_add(1).expect("不溢出");
            if let Some(index) = codes.iter().position(|&entry| entry == (length, code)) {
                return index;
            }
            assert!(length < 32, "没有匹配的码字");
        }
    }

    /// 扩展码（Pseudocode 20）。
    fn read_escape(reader: &mut Reader<'_>) -> i16 {
        let mut n_ext = 0_u32;
        while reader.bit() {
            n_ext = n_ext.checked_add(1).expect("不溢出");
        }
        let value_bits = n_ext.checked_add(ESCAPE_BASE_BITS).expect("不溢出");
        let ext_val = reader.bits(value_bits);
        let magnitude = 1_u64
            .checked_shl(value_bits)
            .and_then(|base| base.checked_add(ext_val))
            .expect("不溢出");
        i16::try_from(magnitude).expect("幅值放得进 i16")
    }

    /// 读一组谱线（Pseudocode 19）：码字序号按 `cb_mod` 进制拆成各谱线，高位在前；随后是符号位和扩展码。
    fn read_tuple(reader: &mut Reader<'_>, book: &SpectrumCodebook, tuple: &mut [i16]) {
        let mut index = read_codeword(reader, book.codes);
        let modulus = usize::from(book.modulus);
        for value in tuple.iter_mut().rev() {
            let digit = index.checked_rem(modulus).expect("除数非零");
            index = index.checked_div(modulus).expect("除数非零");
            *value = i16::try_from(digit)
                .ok()
                .and_then(|digit| digit.checked_sub(i16::from(book.offset)))
                .expect("数位放得进 i16");
        }
        assert_eq!(index, 0, "码字序号超出码本");
        if book.unsigned {
            for value in tuple.iter_mut().filter(|value| **value != 0) {
                if reader.bit() {
                    *value = value.checked_neg().expect("不溢出");
                }
            }
        }
        if book.number == ESCAPE_CODEBOOK {
            for value in tuple.iter_mut() {
                if value.unsigned_abs() == ESCAPE_MAGNITUDE {
                    let magnitude = read_escape(reader);
                    *value = if *value < 0 {
                        magnitude.checked_neg().expect("不溢出")
                    } else {
                        magnitude
                    };
                }
            }
        }
    }

    /// 按 `TS103190-1:v1.4.1:4.2.8` 读回的长帧谱数据。
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub(crate) struct Decoded {
        pub(crate) max_sfb: usize,
        /// 各分段的码本号与频带数。
        sections: Vec<(u8, usize)>,
        pub(crate) quantized: Vec<i16>,
        reference_scale_factor: u8,
        /// 各频带的比例因子，没有传输比例因子的频带为 None（Pseudocode 21）。
        pub(crate) scale_factors: Vec<Option<i64>>,
    }

    pub(crate) fn band_range(band: usize) -> core::ops::Range<usize> {
        let start = SFB_OFFSETS.get(band).expect("频带序号");
        let end = SFB_OFFSETS.get(add(band, 1)).expect("频带序号");
        usize::from(*start)..usize::from(*end)
    }

    /// 读 `single_channel_element` 中 `mono_codec_mode` 到 `asf_snf_data()` 的部分。
    fn decode_audio_data(reader: &mut Reader<'_>) -> Decoded {
        assert!(!reader.bit(), "mono_codec_mode 应为 SIMPLE");
        decode_mono_data(reader)
    }

    /// 读 `mono_data(0)`：`spec_frontend`、`sf_info(ASF, 0, 0)` 和 `sf_data(ASF)`。
    pub(crate) fn decode_mono_data(reader: &mut Reader<'_>) -> Decoded {
        assert!(!reader.bit(), "spec_frontend 应为 ASF");
        let max_sfb = decode_sf_info(reader);
        decode_sf_data(reader, max_sfb)
    }

    /// 读 LFE 的 `mono_data(1)`：`sf_info_lfe()` 的 3 位 `max_sfb[0]` 和 `sf_data(ASF)`，`spec_frontend` 隐含为 ASF
    /// （`TS103190-1:v1.4.1:4.2.6.2`、`TS103190-1:v1.4.1:4.2.7.2`）。
    #[cfg(feature = "ajoc-tables")]
    pub(crate) fn decode_lfe_mono_data(reader: &mut Reader<'_>) -> Decoded {
        let max_sfb = reader.size(3);
        decode_sf_data(reader, max_sfb)
    }

    /// 读关闭 MDCT 立体声处理的 `two_channel_data()`（`TS103190-1:v1.4.1:4.2.6.7`）。
    pub(crate) fn decode_two_channel_data(reader: &mut Reader<'_>) -> (Decoded, Decoded) {
        assert!(!reader.bit(), "b_enable_mdct_stereo_proc 应为 0");
        let first_bands = decode_sf_info(reader);
        let second_bands = decode_sf_info(reader);
        let first = decode_sf_data(reader, first_bands);
        let second = decode_sf_data(reader, second_bands);
        (first, second)
    }

    /// 读长帧的 `sf_info(ASF, 0, 0)`，返回 `max_sfb[0]`。
    fn decode_sf_info(reader: &mut Reader<'_>) -> usize {
        assert!(reader.bit(), "b_long_frame 应为 1");
        reader.size(6)
    }

    /// 读 `sf_data(ASF)`：`asf_section_data()` 到 `asf_snf_data()`。
    fn decode_sf_data(reader: &mut Reader<'_>, max_sfb: usize) -> Decoded {
        // asf_section_data()
        let mut sections = Vec::new();
        let mut covered = 0;
        while covered < max_sfb {
            let codebook = u8::try_from(reader.bits(4)).expect("4 位");
            let mut length = 1;
            loop {
                let increment = reader.size(5);
                length = add(length, increment);
                if increment != SECT_ESC_VAL {
                    break;
                }
            }
            sections.push((codebook, length));
            covered = add(covered, length);
        }
        assert_eq!(covered, max_sfb, "分段应恰好覆盖 max_sfb 个频带");

        // asf_spectral_data()
        let mut quantized = vec![0_i16; LINES];
        let mut sfb_cb = Vec::with_capacity(max_sfb);
        let mut band = 0;
        for &(codebook, length) in &sections {
            let end_band = add(band, length);
            sfb_cb.extend(core::iter::repeat_n(codebook, length));
            if codebook != 0 {
                let book = usize::from(codebook)
                    .checked_sub(1)
                    .and_then(|index| SPECTRUM_CODEBOOKS.get(index))
                    .expect("码本号应在 1–11 内");
                let lines = band_range(band).start..band_range(sub(end_band, 1)).end;
                let lines = quantized.get_mut(lines).expect("谱线范围");
                for tuple in lines.chunks_mut(usize::from(book.dim)) {
                    read_tuple(reader, book, tuple);
                }
            }
            band = end_band;
        }

        // asf_scalefac_data()
        let reference_scale_factor = u8::try_from(reader.bits(8)).expect("8 位");
        let mut scale_factor = i64::from(reference_scale_factor);
        let mut first_found = false;
        let mut scale_factors = vec![None; max_sfb];
        for (band, (codebook, slot)) in sfb_cb.iter().zip(scale_factors.iter_mut()).enumerate() {
            let has_data = quantized
                .get(band_range(band))
                .expect("谱线范围")
                .iter()
                .any(|&value| value != 0);
            if *codebook != 0 && has_data {
                if first_found {
                    // sf_n = sf_(n-1) + cw_idx_n − 60（`TS103190-1:v1.4.1:5.1.3.2`）。
                    let index = read_codeword(reader, &SCALEFAC_CODES);
                    scale_factor = i64::try_from(index)
                        .ok()
                        .and_then(|index| scale_factor.checked_add(index))
                        .and_then(|value| value.checked_sub(60))
                        .expect("不溢出");
                } else {
                    first_found = true;
                }
                *slot = Some(scale_factor);
            }
        }

        // asf_snf_data()
        assert!(!reader.bit(), "b_snf_data_exists 应为 0");
        Decoded {
            max_sfb,
            sections,
            quantized,
            reference_scale_factor,
            scale_factors,
        }
    }

    /// M1 的 TOC 在 `substream_index_table` 之前固定占 68 位，见 frame.rs 的 `write_toc`。
    const TOC_FIXED_BITS: usize = 68;

    /// 全零谱帧中 TOC、`audio_size` 和 `audio_data` 共占的字节数，其后是 metadata 和 presentation 子流。
    const SILENT_HEAD_BYTES: usize = 12 + 2 + 3;

    /// 读回一帧。TOC 的固定部分以及音频数据之后的部分都与全零谱帧相同，子流长度与实际一致。
    /// 返回音频子流的字节数和读出的谱数据。
    pub(crate) fn parse_frame(frame: &[u8]) -> (usize, Decoded) {
        let silent = write_raw_frame(SequenceCounter::FIRST, &LongFrameSpectrum::zero(0), 64)
            .expect("全零谱帧应放得下");
        let mut reader = Reader::new(frame);
        let mut reference = Reader::new(&silent);
        for position in 0..TOC_FIXED_BITS {
            let (bit, expected) = (reader.bit(), reference.bit());
            // 第 2–11 位是随帧变化的 sequence_counter。
            if !(2..12).contains(&position) {
                assert_eq!(bit, expected, "TOC 的固定部分");
            }
        }
        assert_eq!(reader.bits(2), 2, "n_substreams");
        let mut sizes = [0_usize; 2];
        for size in &mut sizes {
            let more = reader.bit();
            let mut value = reader.bits(10);
            if more {
                let high = reader.variable_bits(2).checked_shl(10).expect("不溢出");
                value = value.checked_add(high).expect("不溢出");
            }
            *size = usize::try_from(value).expect("不溢出");
        }
        reader.align();
        let [audio_bytes, presentation_bytes] = sizes;
        assert_eq!(
            add(add(reader.byte_position(), audio_bytes), presentation_bytes),
            frame.len()
        );

        let mut audio_size = reader.bits(15);
        if reader.bit() {
            let high = reader.variable_bits(7).checked_shl(15).expect("不溢出");
            audio_size = audio_size.checked_add(high).expect("不溢出");
        }
        let data_start = reader.byte_position();
        let decoded = decode_audio_data(&mut reader);
        reader.align();
        let audio_size = usize::try_from(audio_size).expect("不溢出");
        assert_eq!(sub(reader.byte_position(), data_start), audio_size);
        assert_eq!(
            frame.get(reader.byte_position()..),
            silent.get(SILENT_HEAD_BYTES..),
            "metadata 与 presentation 子流"
        );
        (audio_bytes, decoded)
    }

    /// 5.1 的 TOC 在 `substream_index_table` 之前固定占 71 位：比 M1 多出 `channel_mode` 的 3 位。
    const FIVE_ONE_TOC_FIXED_BITS: usize = 71;

    /// 按 `TS103190-1:v1.4.1:4.2.6.6` 读回一帧 5.1，返回 L、R、C、LFE、Ls、Rs 的谱数据。
    /// TOC 的固定部分以及音频数据之后的部分都与全零谱帧相同，子流长度与实际一致。
    pub(crate) fn parse_five_one_frame(frame: &[u8]) -> [Decoded; FIVE_ONE_CHANNELS] {
        let zero = [0; FIVE_ONE_CHANNELS].map(LongFrameSpectrum::zero);
        let silent =
            write_five_one_frame(SequenceCounter::FIRST, &zero, 64).expect("全零谱帧应放得下");
        let mut reader = Reader::new(frame);
        let mut reference = Reader::new(&silent);
        for position in 0..FIVE_ONE_TOC_FIXED_BITS {
            let (bit, expected) = (reader.bit(), reference.bit());
            if !(2..12).contains(&position) {
                assert_eq!(bit, expected, "TOC 的固定部分");
            }
        }
        assert_eq!(reader.bits(2), 2, "n_substreams");
        let mut sizes = [0_usize; 2];
        for size in &mut sizes {
            let more = reader.bit();
            let mut value = reader.bits(10);
            if more {
                let high = reader.variable_bits(2).checked_shl(10).expect("不溢出");
                value = value.checked_add(high).expect("不溢出");
            }
            *size = usize::try_from(value).expect("不溢出");
        }
        reader.align();
        let [audio_bytes, presentation_bytes] = sizes;
        assert_eq!(
            add(add(reader.byte_position(), audio_bytes), presentation_bytes),
            frame.len()
        );
        let mut audio_size = reader.bits(15);
        if reader.bit() {
            let high = reader.variable_bits(7).checked_shl(15).expect("不溢出");
            audio_size = audio_size.checked_add(high).expect("不溢出");
        }
        let data_start = reader.byte_position();
        assert_eq!(reader.bits(3), 0, "5_X_codec_mode 应为 SIMPLE");
        let lfe_bands = reader.size(3); // sf_info_lfe 的 max_sfb[0]
        let lfe = decode_sf_data(&mut reader, lfe_bands);
        assert_eq!(reader.bits(2), 0, "coding_config 应为 0");
        assert!(!reader.bit(), "2ch_mode 应为 0");
        let (left, right) = decode_two_channel_data(&mut reader);
        let (left_surround, right_surround) = decode_two_channel_data(&mut reader);
        let centre = decode_mono_data(&mut reader);
        reader.align();
        let audio_size = usize::try_from(audio_size).expect("不溢出");
        assert_eq!(sub(reader.byte_position(), data_start), audio_size);
        let tail = silent
            .len()
            .checked_sub(sub(frame.len(), reader.byte_position()));
        assert_eq!(
            frame.get(reader.byte_position()..),
            tail.and_then(|start| silent.get(start..)),
            "metadata 与 presentation 子流"
        );
        [left, right, centre, lfe, left_surround, right_surround]
    }

    /// 确定性的伪随机数（64 位线性同余），只用于构造测试谱。
    struct Lcg(u64);

    impl Lcg {
        /// [-1, 1) 内的值。
        fn next_unit(&mut self) -> f64 {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            let high = u32::try_from(self.0.wrapping_shr(32)).expect("高 32 位");
            f64::from(high) / 2_147_483_648.0 - 1.0
        }
    }

    /// 构造测试谱：幅度随频率下降，频带 3–4 和 20–23 置零。`peak` 以量化步长为单位，
    /// 量化值的绝对值不超过约 `peak^(3/4)`。
    fn test_lines(seed: u64, scale_factor: u8, peak: f64) -> [f64; LINES] {
        let gain = scale_factor_gain(scale_factor);
        let mut random = Lcg(seed);
        let mut lines = [0.0; LINES];
        for (index, line) in lines.iter_mut().enumerate() {
            let position = f64::from(u32::try_from(index).expect("不溢出")) / 2048.0;
            let falloff = 1.0 - position;
            *line = gain * peak * falloff * falloff * falloff * random.next_unit();
        }
        let silent_bands = [
            band_range(3).start..band_range(4).end,
            band_range(20).start..band_range(23).end,
        ];
        for range in silent_bands {
            lines.get_mut(range).expect("谱线范围").fill(0.0);
        }
        lines
    }

    fn frame_of(spectrum: &LongFrameSpectrum) -> Vec<u8> {
        write_raw_frame(SequenceCounter::FIRST, spectrum, 65_536).expect("帧应放得下")
    }

    /// 解码器重建值离谱线最近：相邻的重建幅值都不更近，符号一致。
    fn assert_nearest(line: f64, quantized: i16, scale_factor: u8) {
        let target = line.abs() / scale_factor_gain(scale_factor);
        let magnitude = quantized.unsigned_abs();
        let error = (target - reconstruct(magnitude)).abs();
        let above = (target - reconstruct(magnitude.checked_add(1).expect("不溢出"))).abs();
        assert!(error <= above, "谱线 {line} 量化为 {quantized}");
        if let Some(below) = magnitude.checked_sub(1) {
            assert!(
                error <= (target - reconstruct(below)).abs(),
                "谱线 {line} 量化为 {quantized}"
            );
        }
        if quantized != 0 {
            assert_eq!(quantized < 0, line < 0.0);
        }
    }

    #[test]
    fn frames_round_trip_through_the_reference_syntax() {
        let cases = [
            (1, 100, 30_000.0),
            (2, 37, 200.0),
            (3, 255, 3.0),
            (4, 0, 0.8),
            (5, 160, 150_000.0),
        ];
        let mut largest_audio_substream = 0;
        for (seed, scale_factor, peak) in cases {
            let lines = test_lines(seed, scale_factor, peak);
            let quantized = quantize_lines(&lines, scale_factor).expect("量化值应在范围内");
            let spectrum = LongFrameSpectrum::quantize(&lines, scale_factor).expect("应能编码");
            assert_eq!(spectrum.reference_scale_factor(), scale_factor);
            let frame = frame_of(&spectrum);
            let (audio_bytes, decoded) = parse_frame(&frame);
            largest_audio_substream = largest_audio_substream.max(audio_bytes);

            assert_eq!(decoded.quantized, quantized, "种子 {seed}");
            let bands = band_slices(&quantized);
            let expected_max_sfb = bands
                .iter()
                .rposition(|band| band.iter().any(|&value| value != 0))
                .map_or(0, |last| add(last, 1));
            assert_eq!(decoded.max_sfb, expected_max_sfb);
            assert!(decoded.sections.iter().all(|&(codebook, _)| codebook <= 11));
            assert_eq!(decoded.reference_scale_factor, scale_factor);
            for (band, scale) in bands.iter().zip(&decoded.scale_factors) {
                let expected = band
                    .iter()
                    .any(|&value| value != 0)
                    .then_some(i64::from(scale_factor));
                assert_eq!(*scale, expected);
            }
            for (&line, &value) in lines.iter().zip(&decoded.quantized) {
                assert_nearest(line, value, scale_factor);
            }

            // 帧长上限对编码后的谱同样生效。
            let exact = frame.len();
            assert!(write_raw_frame(SequenceCounter::FIRST, &spectrum, exact).is_ok());
            assert!(matches!(
                write_raw_frame(SequenceCounter::FIRST, &spectrum, sub(exact, 1)),
                Err(Error::CapacityExceeded { .. })
            ));
        }
        // 至少一帧的音频子流超过 1023 字节，用到 substream_size 的 b_more_bits 扩展。
        assert!(largest_audio_substream > 1023, "{largest_audio_substream}");
    }

    #[test]
    fn spectra_that_quantize_to_zero_equal_the_zero_spectrum() {
        assert_eq!(
            LongFrameSpectrum::quantize(&[0.0; LINES], 100),
            Ok(LongFrameSpectrum::zero(100))
        );
        // 比例因子 100 的步长为 1：幅值 0.5 与重建值 0 和 1 一样近，取 0。
        let mut lines = [0.5; LINES];
        for line in lines.iter_mut().step_by(2) {
            *line = -0.5;
        }
        if let Some(line) = lines.first_mut() {
            *line = -0.0;
        }
        assert_eq!(
            LongFrameSpectrum::quantize(&lines, 100),
            Ok(LongFrameSpectrum::zero(100))
        );
    }

    #[test]
    fn block_scale_follows_the_peak_up_to_the_configured_ceiling() {
        let mut lines = [0.0; LINES];
        assert_eq!(block_scale_factor(&lines, 160), 160);
        *lines.last_mut().expect("末条谱线") = -0.25;
        assert_eq!(block_scale_factor(&lines, 160), 100);
        assert_eq!(block_scale_factor(&lines, 90), 90);

        let midpoint = (reconstruct(128) + reconstruct(129)) / 2.0;
        let edge = midpoint * scale_factor_gain(120);
        let mut select = |peak: f64, ceiling| {
            *lines.last_mut().expect("末条谱线") = -peak;
            block_scale_factor(&lines, ceiling)
        };
        assert_eq!(select(edge * (1.0 - 1e-12), 160), 120);
        assert_eq!(select(edge * (1.0 + 1e-12), 160), 121);
        assert_eq!(select(edge * 2.0 * (1.0 - 1e-12), 160), 124);
        assert_eq!(select(edge, 112), 112);
        assert_eq!(select(f64::MAX, 255), 255);
    }

    #[test]
    fn lines_go_to_the_nearest_reconstructed_magnitude() {
        let unit = scale_factor_gain(100);
        assert_eq!(unit, 1.0);
        let quantize = |value: f64| quantize_line(value, unit, 0, 100).expect("在范围内");
        assert_eq!(quantize(0.5), 0);
        assert_eq!(quantize(0.500_001), 1);
        // 重建幅值 1 与 2^(4/3) 的中点约为 1.7599。
        let midpoint = (reconstruct(1) + reconstruct(2)) / 2.0;
        assert_eq!(quantize(midpoint - 1e-9), 1);
        assert_eq!(quantize(midpoint + 1e-9), 2);
        assert_eq!(quantize(-(midpoint + 1e-9)), -2);
        // 恰好落在重建值上的谱线量化回原值。
        for magnitude in [3_u16, 15, 16, 17, 1000, 8191] {
            let expected = i16::try_from(magnitude).expect("不溢出");
            assert_eq!(quantize(reconstruct(magnitude)), expected);
            assert_eq!(quantize(-reconstruct(magnitude)), -expected);
        }
        // 比例因子加 4，步长加倍。
        let double = scale_factor_gain(104);
        assert_eq!(double, 2.0);
        assert_eq!(quantize_line(2.0 * reconstruct(3), double, 0, 104), Ok(3));
    }

    #[test]
    fn fast_magnitudes_preserve_every_boundary_and_its_neighbors() {
        let old = |n: u16| {
            let x = f64::from(n);
            x * libm::cbrt(x)
        };
        for lower in 0..=MAX_MAGNITUDE {
            let upper = lower.checked_add(1).unwrap();
            let a = old(lower);
            let b = old(upper);
            assert_eq!(reconstruct(lower).to_bits(), a.to_bits());
            let middle = (a + b) / 2.0;
            for y in [a, middle.next_down(), middle, middle.next_up(), b] {
                let magnitude = if y - a > b - y { upper } else { lower };
                let expected = if magnitude > MAX_MAGNITUDE {
                    Err(Error::QuantizedLineOutOfRange {
                        line: 0,
                        scale_factor: 100,
                    })
                } else {
                    Ok(i16::try_from(magnitude).unwrap())
                };
                assert_eq!(quantize_line(y, 1.0, 0, 100), expected, "{lower}, {y}");
                assert_eq!(quantize_line(-y, 1.0, 0, 100), expected.map(|v| -v));
            }
        }
    }

    #[test]
    fn rejects_lines_outside_the_quantizer_range() {
        let mut lines = [0.0; LINES];
        let set = |lines: &mut [f64; LINES], index: usize, value: f64| {
            *lines.get_mut(index).expect("谱线序号") = value;
        };
        set(&mut lines, 7, -reconstruct(8191));
        assert!(LongFrameSpectrum::quantize(&lines, 100).is_ok());
        let midpoint = (reconstruct(8191) + reconstruct(8192)) / 2.0;
        set(&mut lines, 7, midpoint * (1.0 - 1e-12));
        assert!(LongFrameSpectrum::quantize(&lines, 100).is_ok());
        set(&mut lines, 7, midpoint * (1.0 + 1e-12));
        let out_of_range = Err(Error::QuantizedLineOutOfRange {
            line: 7,
            scale_factor: 100,
        });
        assert_eq!(LongFrameSpectrum::quantize(&lines, 100), out_of_range);
        // 报告第一条出错的谱线。
        set(&mut lines, 9, f64::NAN);
        assert_eq!(LongFrameSpectrum::quantize(&lines, 100), out_of_range);
        // 比例因子加 4 后步长加倍，同一条谱线放得下。
        set(&mut lines, 9, 0.0);
        assert!(LongFrameSpectrum::quantize(&lines, 104).is_ok());
        for value in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            set(&mut lines, 7, 0.0);
            set(&mut lines, 9, value);
            assert_eq!(
                LongFrameSpectrum::quantize(&lines, 100),
                Err(Error::NonFiniteSpectralLine { line: 9 })
            );
        }
        // 很大的有限值在任何比例因子下都放不下。
        set(&mut lines, 9, f64::MAX);
        assert_eq!(
            LongFrameSpectrum::quantize(&lines, 255),
            Err(Error::QuantizedLineOutOfRange {
                line: 9,
                scale_factor: 255
            })
        );
    }

    #[test]
    fn escape_codes_follow_pseudocode_20() {
        let cases = [
            (16, "0 0000"),
            (31, "0 1111"),
            (32, "10 00000"),
            (63, "10 11111"),
            (64, "110 000000"),
            (8191, "11111111 0 111111111111"),
        ];
        for (magnitude, expected) in cases {
            let mut w = BitWriter::new(8).expect("上限可换算成位数");
            write_escape(&mut w, magnitude).expect("应放得下");
            assert_eq!(
                bit_string(&w),
                expected.replace(' ', ""),
                "幅值 {magnitude}"
            );
        }
    }

    #[test]
    fn escaped_magnitudes_round_trip_with_their_signs() {
        let magnitudes = [15_u16, 16, 17, 31, 32, 255, 256, 4095, 4096, 8190, 8191];
        let mut lines = [0.0; LINES];
        let mut expected = [0_i16; LINES];
        for (band, magnitude) in magnitudes.into_iter().enumerate() {
            // 每个频带的第一条谱线，正负交替。
            let line = band_range(band).start;
            let value = i16::try_from(magnitude).expect("不溢出");
            let (line_value, quantized) = if band.is_multiple_of(2) {
                (reconstruct(magnitude), value)
            } else {
                (-reconstruct(magnitude), -value)
            };
            *lines.get_mut(line).expect("谱线序号") = line_value;
            *expected.get_mut(line).expect("谱线序号") = quantized;
        }
        let spectrum = LongFrameSpectrum::quantize(&lines, 100).expect("应能编码");
        let (_, decoded) = parse_frame(&frame_of(&spectrum));
        assert_eq!(decoded.quantized, expected);
        assert_eq!(decoded.max_sfb, magnitudes.len());
    }

    #[test]
    fn section_lengths_escape_at_31_bands() {
        let cases = [
            (1, "0011 00000"),
            (31, "0011 11110"),
            (32, "0011 11111 00000"),
            (62, "0011 11111 11110"),
            (63, "0011 11111 11111 00000"),
        ];
        for (bands, expected) in cases {
            let mut w = BitWriter::new(8).expect("上限可换算成位数");
            write_section_header(&mut w, 3, bands).expect("应放得下");
            assert_eq!(bit_string(&w), expected.replace(' ', ""), "{bands} 个频带");
            assert_eq!(section_header_bits(bands), w.bit_len());
        }
    }

    /// 动态规划的结果与逐一枚举分段方式得到的最少位数相同。给定分段后，各段独立取位数最少的码本。
    #[test]
    fn sections_minimize_the_coded_bits() {
        // 前 12 个频带：0–2 和 8–9 需要码本 11，3–7 全为零，10–11 的幅值不超过 2。
        let limits = [40, 40, 40, 0, 0, 0, 0, 0, 40, 40, 2, 2];
        let mut random = Lcg(6);
        let mut quantized = [0_i16; LINES];
        for (band, limit) in limits.into_iter().enumerate() {
            for value in quantized.get_mut(band_range(band)).expect("谱线范围") {
                *value = (random.next_unit() * f64::from(limit)).round() as i16;
            }
        }
        let encodings = band_slices(&quantized)
            .into_iter()
            .take(limits.len())
            .map(band_encodings)
            .collect::<Result<Vec<_>>>()
            .expect("应能编码");
        let sections = choose_sections(&encodings).expect("总有分段");
        let covered = sections
            .iter()
            .map(|section| section.bands.len())
            .fold(0, add);
        assert_eq!(covered, encodings.len());
        let used: Vec<u8> = sections.iter().map(|section| section.codebook).collect();
        let chosen = sections.iter().fold(0, |total, section| {
            let data = section.bands.iter().map(|band| band.bit_len()).fold(0, add);
            add(add(total, section_header_bits(section.bands.len())), data)
        });

        let section_bits = |start: usize, end: usize| {
            let bands = encodings.get(start..end).expect("频带范围");
            (0..CODEBOOK_COUNT)
                .filter_map(|codebook| {
                    bands
                        .iter()
                        .map(|band| band.get(codebook)?.as_ref().map(BitWriter::bit_len))
                        .try_fold(0, |total, bits| Some(add(total, bits?)))
                })
                .min()
                .map(|data| add(data, section_header_bits(sub(end, start))))
                .expect("码本 11 总能编码")
        };
        let boundaries = sub(encodings.len(), 1);
        let brute_force = (0..1_u32 << boundaries)
            .map(|mask| {
                let mut start = 0;
                let mut total = 0;
                for end in 1..=encodings.len() {
                    let boundary = u32::try_from(sub(end, 1)).expect("不溢出");
                    let split = mask.checked_shr(boundary).expect("移位量小于 32") & 1 == 1;
                    if end == encodings.len() || split {
                        total = add(total, section_bits(start, end));
                        start = end;
                    }
                }
                total
            })
            .min()
            .expect("至少有一种分段");
        assert_eq!(chosen, brute_force);
        // 这组数据的最优分段同时用到码本 0 和码本 11。
        assert!(used.contains(&0) && used.contains(&11), "{used:?}");
    }

    #[test]
    fn payload_limit_holds_the_worst_case() {
        // 整帧一个分段时，各码本的最坏情况：每个码字取最长码长，每条谱线都有符号位，码本 11 的每条谱线都带
        // 21 位扩展码（幅值 4096–8191）。分段选择取位数最少的方案，不会超过整帧用码本 11 的位数。
        let longest_escape = write_escape_bits(MAX_MAGNITUDE);
        assert_eq!(longest_escape, 21);
        let worst = SPECTRUM_CODEBOOKS
            .iter()
            .map(|book| {
                let dim = usize::from(book.dim);
                let longest = book
                    .codes
                    .iter()
                    .map(|&(length, _)| usize::from(length))
                    .max()
                    .expect("码本非空");
                let signs = if book.unsigned { dim } else { 0 };
                let escapes = if book.number == ESCAPE_CODEBOOK {
                    dim.checked_mul(longest_escape).expect("不溢出")
                } else {
                    0
                };
                let per_codeword = add(add(longest, signs), escapes);
                LINES
                    .checked_div(dim)
                    .and_then(|codewords| codewords.checked_mul(per_codeword))
                    .expect("不溢出")
            })
            .max()
            .expect("共 11 个码本");
        let limit_bits = PAYLOAD_LIMIT_BYTES.checked_mul(8).expect("不溢出");
        assert!(
            add(worst, section_header_bits(NUM_SFB)) <= limit_bits,
            "{worst}"
        );
        let longest_delta = SCALEFAC_CODES
            .iter()
            .map(|&(length, _)| usize::from(length))
            .max()
            .expect("码本非空");
        let deltas = sub(NUM_SFB, 1).checked_mul(longest_delta).expect("不溢出");
        assert!(deltas <= limit_bits);
    }

    fn write_escape_bits(magnitude: u16) -> usize {
        let mut w = BitWriter::new(8).expect("上限可换算成位数");
        write_escape(&mut w, magnitude).expect("应放得下");
        w.bit_len()
    }
}
