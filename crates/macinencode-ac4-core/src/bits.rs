//! 有界 bit writer。
//!
//! 字段按高位在前的顺序写出（`TS103190-1:v1.4.1:4.1`）。写入器在构造时给定字节上限，对应
//! ADR-0003 第 7 条的单帧字节上限；写入会越过上限时返回 [`Error::CapacityExceeded`]。
//! 每个写入方法都在修改状态之前完成全部校验，所以出错时写入器保持原样。
//!
//! 长度字段位于子结构之前时，可以先用另一个写入器保存子结构。
//! `audio_size` 计入 `audio_data` 及其后的 `fill_bits` 和对齐位（`TS103190-1:v1.4.1:4.3.4.1`），
//! `substream_size` 计入整个子流（`TS103190-1:v1.4.1:4.3.3.12.4`）。两者都以字节计，在对应内容对齐后取 `bit_len() / 8`。
//! `tools_metadata_size` 以位计，直接取 DRC 与 DE 元数据的 `bit_len()`（`TS103190-1:v1.4.1:4.3.12.1.1`）。
//! 写出长度字段后，用 [`BitWriter::append`] 接上子结构。

use crate::error::{Error, Result};

/// 本实现接受 `1..=32` 位的 `variable_bits()` 分组。EMDF 的 `smpoffst` 和 `duration` 使用 11 位分组
/// （`TS103190-1:v1.4.1:4.2.14.14`）。
const MAX_VARIABLE_BITS_WIDTH: u32 = 32;

/// 高位在前、有字节上限的写入器。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BitWriter {
    bytes: Vec<u8>,
    bit_len: usize,
    limit_bits: usize,
}

impl BitWriter {
    /// 构造最多写入 `limit_bytes` 字节的写入器。
    ///
    /// # Errors
    ///
    /// `limit_bytes` 换算成位数时溢出，返回 [`Error::CapacityTooLarge`]。
    pub fn new(limit_bytes: usize) -> Result<Self> {
        let limit_bits = limit_bytes
            .checked_mul(8)
            .ok_or(Error::CapacityTooLarge { limit_bytes })?;
        Ok(Self {
            bytes: Vec::new(),
            bit_len: 0,
            limit_bits,
        })
    }

    /// 不含任何位、上限为 0 的写入器，表示空的子结构。
    pub(crate) const fn empty() -> Self {
        Self {
            bytes: Vec::new(),
            bit_len: 0,
            limit_bits: 0,
        }
    }

    /// 已写入的位数。
    #[must_use]
    pub const fn bit_len(&self) -> usize {
        self.bit_len
    }

    /// 写入上限，单位为位，总是 8 的倍数。
    #[must_use]
    pub const fn limit_bits(&self) -> usize {
        self.limit_bits
    }

    /// 当前写入位置是否在字节边界上。
    #[must_use]
    pub const fn is_byte_aligned(&self) -> bool {
        self.bit_len & 7 == 0
    }

    /// 写出 `value` 的低 `width` 位，高位在前。`width` 为 0 时只接受 `value = 0`，不写入任何位。
    ///
    /// # Errors
    ///
    /// - `width` 超过 64：[`Error::BitWidthTooLarge`]。
    /// - `value` 无法用 `width` 位表示：[`Error::ValueTooWide`]。
    /// - 写入会越过上限：[`Error::CapacityExceeded`]。
    pub fn write_bits(&mut self, value: u64, width: u32) -> Result<()> {
        if width > 64 {
            return Err(Error::BitWidthTooLarge { width });
        }
        // 位宽为 64 时 checked_shr 返回 None，任何取值都放得下。
        if value.checked_shr(width).is_some_and(|rest| rest != 0) {
            return Err(Error::ValueTooWide { value, width });
        }
        self.ensure_room(bit_count(width))?;
        self.push_bits(value, width);
        Ok(())
    }

    /// 写出一位，`true` 为 1。
    ///
    /// # Errors
    ///
    /// 写入会越过上限：[`Error::CapacityExceeded`]。
    pub fn write_bool(&mut self, bit: bool) -> Result<()> {
        self.write_bits(u64::from(bit), 1)
    }

    /// 按 `variable_bits(n_bits)` 写出 `value`。
    ///
    /// 编码由 `TS103190-1:v1.4.1:4.2.2` 表 3 的解码过程反推。解码时每读一组 `n_bits` 位就加到累计值上；
    /// 若随后的 `b_read_more` 为 1，累计值先左移 `n_bits` 位再加 `1 << n_bits`。因此编码时反复取出低
    /// `n_bits` 位作为一组并右移，剩余值不为 0 就减 1 后继续；最后逆序写出各组，除最后一组外每组后跟
    /// `b_read_more = 1`，最后一组后跟 0。
    ///
    /// 规范中这类字段通常还带固定偏移，例如 `n_presentations = variable_bits(2) + 2`，偏移由调用方先减去。
    ///
    /// # Errors
    ///
    /// - `n_bits` 不在 `1..=32` 内：[`Error::InvalidVariableBitsWidth`]。
    /// - 写入会越过上限：[`Error::CapacityExceeded`]。
    pub fn write_variable_bits(&mut self, value: u64, n_bits: u32) -> Result<()> {
        if !(1..=MAX_VARIABLE_BITS_WIDTH).contains(&n_bits) {
            return Err(Error::InvalidVariableBitsWidth { n_bits });
        }
        let mask = u64::MAX
            .checked_shr(64_u32.saturating_sub(n_bits))
            .unwrap_or(0);
        let mut groups = Vec::new();
        let mut rest = value;
        loop {
            groups.push(rest & mask);
            rest = rest.checked_shr(n_bits).unwrap_or(0);
            if rest == 0 {
                break;
            }
            // 此处 rest > 0，减 1 不会下溢。
            rest = rest.saturating_sub(1);
        }
        let group_bits = bit_count(n_bits).saturating_add(1);
        self.ensure_room(groups.len().saturating_mul(group_bits))?;
        let last = groups.len().saturating_sub(1);
        for (index, group) in groups.iter().rev().enumerate() {
            self.push_bits(*group, n_bits);
            self.push_bit(index < last);
        }
        Ok(())
    }

    /// 用 0 补到下一个字节边界，已经对齐时不写入（`TS103190-1:v1.4.1:4.3.4.3`）。
    ///
    /// 上限总是整字节，而已写位数不超过上限，所以补齐不会越过上限，本方法不会失败。
    pub fn byte_align(&mut self) {
        let padding = self.bit_len.wrapping_neg() & 7;
        for _ in 0..padding {
            self.push_bit(false);
        }
    }

    /// 在当前位置写出整字节数据，当前位置不必在字节边界上。
    ///
    /// # Errors
    ///
    /// 写入会越过上限：[`Error::CapacityExceeded`]。
    pub fn write_bytes(&mut self, bytes: &[u8]) -> Result<()> {
        self.ensure_room(bytes.len().saturating_mul(8))?;
        for byte in bytes {
            self.push_bits(u64::from(*byte), 8);
        }
        Ok(())
    }

    /// 把 `other` 已写入的全部位接在当前位置之后，两者的位数都不必是 8 的倍数。
    ///
    /// # Errors
    ///
    /// 写入会越过上限：[`Error::CapacityExceeded`]。
    pub fn append(&mut self, other: &Self) -> Result<()> {
        self.ensure_room(other.bit_len)?;
        for bit in other.bits() {
            self.push_bit(bit);
        }
        Ok(())
    }

    /// 结束写入，返回全部字节。
    ///
    /// # Errors
    ///
    /// 写入位置不在字节边界上：[`Error::NotByteAligned`]。需要补齐时先调用 [`BitWriter::byte_align`]。
    pub fn finish(self) -> Result<Vec<u8>> {
        if self.is_byte_aligned() {
            Ok(self.bytes)
        } else {
            Err(Error::NotByteAligned {
                bit_len: self.bit_len,
            })
        }
    }

    /// 已写入的位，按写入顺序写成 `0`、`1` 字符串。只用于测试比对字段布局。
    #[cfg(test)]
    pub(crate) fn bit_string(&self) -> String {
        self.bits().map(|bit| if bit { '1' } else { '0' }).collect()
    }

    /// 按写入顺序逐位给出已写入的内容。
    fn bits(&self) -> impl Iterator<Item = bool> + '_ {
        self.bytes
            .iter()
            .flat_map(|byte| (0..8_u32).rev().map(move |shift| bit_at(*byte, shift)))
            .take(self.bit_len)
    }

    /// 检查再写入 `additional_bits` 位是否越过上限。
    fn ensure_room(&self, additional_bits: usize) -> Result<()> {
        let required_bits = self.bit_len.saturating_add(additional_bits);
        if required_bits > self.limit_bits {
            return Err(Error::CapacityExceeded {
                limit_bits: self.limit_bits,
                required_bits,
            });
        }
        Ok(())
    }

    /// 写出 `value` 的低 `width` 位。调用方已经检查过位宽和容量。
    fn push_bits(&mut self, value: u64, width: u32) {
        for shift in (0..width).rev() {
            self.push_bit(value.checked_shr(shift).is_some_and(|rest| rest & 1 == 1));
        }
    }

    /// 写出一位。调用方已经检查过容量，所以位计数不会溢出。
    fn push_bit(&mut self, bit: bool) {
        let offset = self.bit_len & 7;
        if offset == 0 {
            self.bytes.push(0);
        }
        if bit && let Some(last) = self.bytes.last_mut() {
            *last |= 0x80_u8.checked_shr(bit_offset(offset)).unwrap_or(0);
        }
        self.bit_len = self.bit_len.saturating_add(1);
    }
}

/// 字节 `byte` 中从低位数第 `shift` 位的值，`shift` 取 `0..8`。
fn bit_at(byte: u8, shift: u32) -> bool {
    byte.checked_shr(shift).is_some_and(|rest| rest & 1 == 1)
}

/// 把位宽换算成位数。`u32` 在本项目支持的平台上都能放进 `usize`。
fn bit_count(width: u32) -> usize {
    usize::try_from(width).unwrap_or(usize::MAX)
}

/// 把字节内的位偏移（`0..8`）换算成移位量。
fn bit_offset(offset: usize) -> u32 {
    u32::try_from(offset).unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn writer(limit_bytes: usize) -> BitWriter {
        BitWriter::new(limit_bytes).expect("上限应可换算成位数")
    }

    fn bit_string(writer: &BitWriter) -> String {
        writer
            .bits()
            .map(|bit| if bit { '1' } else { '0' })
            .collect()
    }

    /// 按 `TS103190-1:v1.4.1:4.2.2` 表 3 读出 `variable_bits(n_bits)`，返回值和读过的位数。
    /// 只用于结构一致性检查。
    fn read_variable_bits(bits: &[bool], n_bits: u32) -> (u128, usize) {
        let width = bit_count(n_bits);
        let mut iter = bits.iter();
        let mut value = 0_u128;
        let mut read = 0_usize;
        loop {
            let mut group = 0_u128;
            for _ in 0..width {
                let bit = *iter.next().expect("分组位数不足");
                group = group
                    .checked_shl(1)
                    .and_then(|shifted| shifted.checked_add(u128::from(bit)))
                    .expect("分组不溢出");
            }
            value = value.checked_add(group).expect("累计值不溢出");
            let more = *iter.next().expect("缺少 b_read_more");
            read = read
                .checked_add(width)
                .and_then(|count| count.checked_add(1))
                .expect("位数不溢出");
            if !more {
                return (value, read);
            }
            let step = 1_u128.checked_shl(n_bits).expect("移位量小于 128");
            value = value
                .checked_shl(n_bits)
                .and_then(|shifted| shifted.checked_add(step))
                .expect("累计值不溢出");
        }
    }

    #[test]
    fn writes_most_significant_bit_first_across_bytes() {
        let mut w = writer(8);
        w.write_bits(0b101, 3).expect("3 位应放得下");
        w.write_bits(0b1_1111, 5).expect("5 位应放得下");
        w.write_bits(0xABC, 12).expect("12 位应放得下");
        w.write_bits(0x5, 4).expect("4 位应放得下");
        assert_eq!(w.finish().expect("应已对齐"), [0xBF, 0xAB, 0xC5]);
    }

    #[test]
    fn writes_full_64_bit_values() {
        let mut w = writer(16);
        w.write_bits(0x0123_4567_89AB_CDEF, 64)
            .expect("64 位应放得下");
        w.write_bits(u64::MAX, 64).expect("64 位应放得下");
        let bytes = w.finish().expect("应已对齐");
        assert_eq!(
            bytes,
            [
                0x01, 0x23, 0x45, 0x67, 0x89, 0xAB, 0xCD, 0xEF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF,
                0xFF, 0xFF
            ]
        );
    }

    #[test]
    fn zero_width_writes_nothing_and_accepts_only_zero() {
        let mut w = writer(1);
        w.write_bits(0, 0).expect("0 位写 0 应成功");
        assert_eq!(w.bit_len(), 0);
        assert_eq!(
            w.write_bits(1, 0),
            Err(Error::ValueTooWide { value: 1, width: 0 })
        );
        assert_eq!(w.bit_len(), 0);
    }

    #[test]
    fn rejects_wide_values_and_widths() {
        let mut w = writer(16);
        assert_eq!(
            w.write_bits(8, 3),
            Err(Error::ValueTooWide { value: 8, width: 3 })
        );
        assert_eq!(
            w.write_bits(0, 65),
            Err(Error::BitWidthTooLarge { width: 65 })
        );
        assert_eq!(w.bit_len(), 0);
    }

    #[test]
    fn capacity_errors_leave_the_writer_unchanged() {
        let mut w = writer(1);
        w.write_bits(0b101, 3).expect("3 位应放得下");
        assert_eq!(
            w.write_bits(0, 6),
            Err(Error::CapacityExceeded {
                limit_bits: 8,
                required_bits: 9
            })
        );
        assert_eq!(bit_string(&w), "101");
        w.write_bits(0b11111, 5).expect("恰好写满");
        assert_eq!(
            w.write_bool(false),
            Err(Error::CapacityExceeded {
                limit_bits: 8,
                required_bits: 9
            })
        );
        assert_eq!(w.finish().expect("应已对齐"), [0xBF]);
    }

    #[test]
    fn rejects_limits_that_overflow_bit_counts() {
        assert_eq!(
            BitWriter::new(usize::MAX),
            Err(Error::CapacityTooLarge {
                limit_bytes: usize::MAX
            })
        );
        let largest = usize::MAX.checked_div(8).expect("除数不为 0");
        assert_eq!(
            writer(largest).limit_bits(),
            largest.checked_mul(8).expect("不溢出")
        );
    }

    #[test]
    fn byte_align_pads_with_zeros_from_every_offset() {
        for offset in 0..8_usize {
            let mut w = writer(2);
            for _ in 0..offset {
                w.write_bool(true).expect("1 位应放得下");
            }
            w.byte_align();
            let expected_len = if offset == 0 { 0 } else { 8 };
            assert_eq!(w.bit_len(), expected_len, "偏移 {offset}");
            let ones = "1".repeat(offset);
            let zeros = "0".repeat(expected_len.saturating_sub(offset));
            assert_eq!(bit_string(&w), format!("{ones}{zeros}"), "偏移 {offset}");
        }
    }

    #[test]
    fn byte_align_never_exceeds_the_limit() {
        let mut w = writer(1);
        w.write_bits(0b1, 1).expect("1 位应放得下");
        w.byte_align();
        assert_eq!(w.bit_len(), w.limit_bits());
        w.byte_align();
        assert_eq!(w.finish().expect("应已对齐"), [0x80]);
    }

    #[test]
    fn finish_requires_byte_alignment() {
        let mut w = writer(1);
        w.write_bits(0b101, 3).expect("3 位应放得下");
        assert_eq!(w.finish(), Err(Error::NotByteAligned { bit_len: 3 }));
    }

    #[test]
    fn append_joins_unaligned_writers() {
        let mut head = writer(2);
        head.write_bits(0b101, 3).expect("3 位应放得下");
        let mut tail = writer(1);
        tail.write_bits(0b110_0110, 7).expect("7 位应放得下");
        head.append(&tail).expect("10 位应放得下");
        assert_eq!(bit_string(&head), "1011100110");
        head.byte_align();
        assert_eq!(head.finish().expect("应已对齐"), [0xB9, 0x80]);
    }

    #[test]
    fn append_checks_capacity_first() {
        let mut head = writer(1);
        head.write_bits(0b10101, 5).expect("5 位应放得下");
        let mut tail = writer(1);
        tail.write_bits(0b1111, 4).expect("4 位应放得下");
        assert_eq!(
            head.append(&tail),
            Err(Error::CapacityExceeded {
                limit_bits: 8,
                required_bits: 9
            })
        );
        assert_eq!(bit_string(&head), "10101");
    }

    #[test]
    fn write_bytes_works_at_any_offset() {
        let mut w = writer(3);
        w.write_bool(true).expect("1 位应放得下");
        w.write_bytes(&[0xFF, 0x00]).expect("16 位应放得下");
        w.byte_align();
        assert_eq!(w.finish().expect("应已对齐"), [0xFF, 0x80, 0x00]);

        let mut full = writer(2);
        full.write_bool(true).expect("1 位应放得下");
        assert_eq!(
            full.write_bytes(&[0, 0]),
            Err(Error::CapacityExceeded {
                limit_bits: 16,
                required_bits: 17
            })
        );
        assert_eq!(full.bit_len(), 1);
    }

    #[test]
    fn variable_bits_match_hand_derived_patterns() {
        // 按表 3 的解码过程手算：n_bits = 2 时一组可表示 0..=3，两组可表示 4..=19，20 起需要三组。
        let cases: [(u64, &str); 6] = [
            (0, "000"),
            (3, "110"),
            (4, "001000"),
            (5, "001010"),
            (19, "111110"),
            (20, "001001000"),
        ];
        for (value, expected) in cases {
            let mut w = writer(4);
            w.write_variable_bits(value, 2).expect("应放得下");
            assert_eq!(bit_string(&w), expected, "值 {value}");
        }
    }

    #[test]
    fn variable_bits_encodes_the_eleven_bit_group_boundary() {
        let cases: &[(u64, usize, &[u8])] =
            &[(2047, 12, &[0xFF, 0xE0]), (2048, 24, &[0x00, 0x10, 0x00])];
        for &(value, expected_bits, expected_bytes) in cases {
            let mut w = writer(3);
            w.write_variable_bits(value, 11).expect("应放得下");
            assert_eq!(w.bit_len(), expected_bits, "值 {value}");
            w.byte_align();
            assert_eq!(w.finish().expect("应已对齐"), expected_bytes, "值 {value}");
        }
    }

    #[test]
    fn variable_bits_round_trip_through_the_table_3_reader() {
        for n_bits in [2_u32, 3, 5, 7, 8] {
            let large = [u64::from(u32::MAX), u64::MAX];
            for value in (0..20_000_u64).chain(large) {
                let mut w = writer(64);
                w.write_variable_bits(value, n_bits).expect("应放得下");
                let bits: Vec<bool> = w.bits().collect();
                let (decoded, read) = read_variable_bits(&bits, n_bits);
                assert_eq!(decoded, u128::from(value), "n_bits {n_bits}，值 {value}");
                assert_eq!(read, bits.len(), "n_bits {n_bits}，值 {value}");
            }
        }
    }

    #[test]
    fn variable_bits_validate_width_and_capacity() {
        let mut w = writer(1);
        assert_eq!(
            w.write_variable_bits(1, 0),
            Err(Error::InvalidVariableBitsWidth { n_bits: 0 })
        );
        assert_eq!(
            w.write_variable_bits(1, 33),
            Err(Error::InvalidVariableBitsWidth { n_bits: 33 })
        );
        w.write_bits(0b111, 3).expect("3 位应放得下");
        assert_eq!(
            w.write_variable_bits(20, 2),
            Err(Error::CapacityExceeded {
                limit_bits: 8,
                required_bits: 12
            })
        );
        assert_eq!(bit_string(&w), "111");
    }
}
