//! 同步帧的 16 位 CRC。
//!
//! `ac4_syncframe` 的 `sync_word` 为 0xAC41 时，帧末尾带 16 位 `crc_word`（`TS103190-1:v1.4.1:G.3.1`）。
//! 算法依据 `TS103190-1:v1.4.1:G.4.2`：生成多项式 x¹⁶ + x¹⁵ + x² + 1，移位寄存器初值 0x0000，
//! 输入和结果都不反射，不做末尾异或。
//!
//! 保护范围是 `frame_size` 加 `raw_ac4_frame`，不含 `sync_word`。封装代码按这个顺序调用 [`Crc16::update`]。
//! 解码端把保护范围和随后的 `crc_word` 一起送入同一算法，结果应为 0x0000。

/// 生成多项式 x¹⁶ + x¹⁵ + x² + 1 去掉最高次项后的系数。
const POLYNOMIAL: u16 = 0x8005;

/// 按字节累加的 CRC 计算器，按位计算，不用查找表。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Crc16 {
    register: u16,
}

impl Crc16 {
    /// 寄存器初值为 0x0000 的计算器。
    #[must_use]
    pub const fn new() -> Self {
        Self { register: 0 }
    }

    /// 按顺序送入数据，可以分多次调用，结果与一次送入全部数据相同。
    pub fn update(&mut self, bytes: &[u8]) {
        for byte in bytes {
            // 字节从高位起进入寄存器的高 8 位。
            self.register ^= u16::from_be_bytes([*byte, 0]);
            for _ in 0..8 {
                let carry = self.register & 0x8000 != 0;
                self.register = self.register.wrapping_shl(1);
                if carry {
                    self.register ^= POLYNOMIAL;
                }
            }
        }
    }

    /// 已送入数据的 CRC。
    #[must_use]
    pub const fn value(&self) -> u16 {
        self.register
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn checksum(bytes: &[u8]) -> u16 {
        let mut crc = Crc16::new();
        crc.update(bytes);
        crc.value()
    }

    #[test]
    fn matches_the_published_check_value() {
        // 公开的 CRC 参数目录中，CRC-16/UMTS 的参数与 G.4.2 相同：0x8005、初值 0、不反射、不异或。
        // 它对 ASCII "123456789" 的校验值是 0xFEE8，这里用作与本实现无关的参考值。
        assert_eq!(checksum(b"123456789"), 0xFEE8);
    }

    #[test]
    fn empty_input_keeps_the_initial_value() {
        assert_eq!(checksum(&[]), 0x0000);
    }

    #[test]
    fn payload_followed_by_its_crc_yields_zero() {
        // G.4.2 中解码端的校验方式：保护范围后接大端的 crc_word，再算一遍结果为 0。
        let payload = [0x00, 0x1C, 0x8A, 0x01, 0x40, 0xFF, 0x00, 0x7E];
        let mut crc = Crc16::new();
        crc.update(&payload);
        let word = crc.value();
        crc.update(&word.to_be_bytes());
        assert_eq!(crc.value(), 0x0000);
    }

    #[test]
    fn split_updates_match_a_single_update() {
        let data = b"frame_size and raw_ac4_frame";
        for split in 0..=data.len() {
            let (head, tail) = data.split_at(split);
            let mut crc = Crc16::new();
            crc.update(head);
            crc.update(tail);
            assert_eq!(crc.value(), checksum(data), "切分位置 {split}");
        }
    }
}
