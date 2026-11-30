//! ADR-0011 的码率模式：固定量化，或按目标码率逐帧分配字节的恒定码率。
//!
//! 48 kHz、每帧 2048 个采样时帧率为 23.4375 帧/秒，每帧平均 `R / 187.5` 字节。第 k 帧（从 0 起）分配
//! `S_k = ⌊2(k + 1)R / 375⌋ − ⌊2kR / 375⌋` 字节，前 k 帧累计 `⌊2kR / 375⌋` 字节，相邻帧至多差 1 字节。
//! 运算都用受检整数，不经浮点。

use crate::error::{Error, Result};

/// 恒定码率的上限（bit/s）。每帧 8000 字节，连同 TOC 和填充仍低于 ADR-0004 实测的 8192 字节子流上限。
pub const MAX_CONSTANT_BIT_RATE: u32 = 1_500_000;

/// 恒定码率的目标值 `R`，单位 bit/s，取 1 至 [`MAX_CONSTANT_BIT_RATE`]。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ConstantBitRate(u32);

impl ConstantBitRate {
    /// # Errors
    ///
    /// `bit_rate` 为 0 或超过 [`MAX_CONSTANT_BIT_RATE`]：[`Error::ConstantBitRateOutOfRange`]。
    pub const fn new(bit_rate: u32) -> Result<Self> {
        if bit_rate == 0 || bit_rate > MAX_CONSTANT_BIT_RATE {
            return Err(Error::ConstantBitRateOutOfRange { bit_rate });
        }
        Ok(Self(bit_rate))
    }

    /// 目标码率（bit/s）。
    #[must_use]
    pub const fn bit_rate(self) -> u32 {
        self.0
    }

    /// 前 `frames` 帧的累计字节数 `⌊2 × frames × R / 375⌋`。`u128` 中不会溢出。
    fn cumulative_bytes(self, frames: u64) -> u128 {
        // 375 = 2 × 8 × 48000 / 2048。
        u128::from(frames)
            .saturating_mul(2)
            .saturating_mul(u128::from(self.0))
            / 375
    }

    /// 第 `frame` 帧（从 0 起）的 raw 帧长 `S_k`（ADR-0011 第 2 条）。
    ///
    /// # Errors
    ///
    /// 帧序号加 1 溢出：[`Error::ConstantRateFrameIndexOverflow`]。
    pub fn frame_bytes(self, frame: u64) -> Result<usize> {
        let next = frame
            .checked_add(1)
            .ok_or(Error::ConstantRateFrameIndexOverflow { frame })?;
        let bytes = self
            .cumulative_bytes(next)
            .checked_sub(self.cumulative_bytes(frame))
            .ok_or(Error::ConstantRateFrameIndexOverflow { frame })?;
        usize::try_from(bytes).map_err(|_| Error::ConstantRateFrameIndexOverflow { frame })
    }

    /// 最大计划帧长 `⌈2R / 375⌉`。
    #[must_use]
    pub const fn max_frame_bytes(self) -> usize {
        // R ≤ 1 500 000，结果至多 8000。
        (self.0 as u64).saturating_mul(2).div_ceil(375) as usize
    }

    /// `ac4_bitrate_dsi` 的 `bit_rate_precision`（ADR-0011 第 4 条）。令 `L = ⌊2R/375⌋`、`H = ⌈2R/375⌉`，
    /// 有限样本序列的平均码率落在 `[375L/2, 375H/2]` 内，取 `⌈max(2R − 375L, 375H − 2R) / 2⌉`。
    #[must_use]
    pub const fn precision(self) -> u32 {
        let twice = (self.0 as u64).saturating_mul(2);
        let low = (twice / 375).saturating_mul(375);
        let high = twice.div_ceil(375).saturating_mul(375);
        let below = twice.saturating_sub(low);
        let above = high.saturating_sub(twice);
        let spread = if below > above { below } else { above };
        // 至多 187，放得进 u32。
        spread.div_ceil(2) as u32
    }
}

/// 核心的码率模式（ADR-0011 第 1、5 条）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum RateControl {
    /// 按比例因子上限量化，帧长随内容变化，超出帧长上限时报错（ADR-0003 第 7 条）。
    #[default]
    Fixed,
    /// 恒定码率：每帧补齐到 [`ConstantBitRate::frame_bytes`]，TOC 写 `wait_frames = 0`。
    Constant(ConstantBitRate),
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rate(bit_rate: u32) -> ConstantBitRate {
        ConstantBitRate::new(bit_rate).expect("码率合法")
    }

    #[test]
    fn bit_rates_are_bounded() {
        assert_eq!(
            ConstantBitRate::new(0),
            Err(Error::ConstantBitRateOutOfRange { bit_rate: 0 })
        );
        assert_eq!(
            ConstantBitRate::new(1_500_001),
            Err(Error::ConstantBitRateOutOfRange {
                bit_rate: 1_500_001
            })
        );
        assert_eq!(rate(1).bit_rate(), 1);
        assert_eq!(rate(MAX_CONSTANT_BIT_RATE).max_frame_bytes(), 8000);
    }

    /// 1500、768 kbps 每帧恰为 8000、4096 字节；256、128 kbps 在两个整数之间交替，累计值不偏离。
    #[test]
    fn frames_share_the_cumulative_allotment() {
        for (bit_rate, sizes) in [
            (1_500_000, [8000, 8000, 8000, 8000]),
            (768_000, [4096, 4096, 4096, 4096]),
            (256_000, [1365, 1365, 1366, 1365]),
            (128_000, [682, 683, 683, 682]),
            (113_250, [604, 604, 604, 604]),
            (113_100, [603, 603, 603, 603]),
        ] {
            let rate = rate(bit_rate);
            let found: Vec<_> = (0..4)
                .map(|k| rate.frame_bytes(k).expect("帧序号合法"))
                .collect();
            assert_eq!(found, sizes, "{bit_rate} bit/s");
        }
        // 256 kbps 的前 26 帧共 35498 字节（ADR-0011 第 4 条）。
        let total: usize = (0..26)
            .map(|k| rate(256_000).frame_bytes(k).expect("帧序号合法"))
            .sum();
        assert_eq!(total, 35_498);
        for bit_rate in [1, 128_000, 256_000, 1_500_000] {
            let rate = rate(bit_rate);
            for k in [0, 1, 1000, u64::MAX - 1] {
                let bytes = rate.frame_bytes(k).expect("帧序号合法");
                let below_max = rate.max_frame_bytes().checked_sub(bytes);
                assert!(
                    below_max.is_some_and(|d| d <= 1),
                    "{bit_rate} bit/s 第 {k} 帧"
                );
            }
        }
    }

    #[test]
    fn the_last_frame_index_overflows() {
        assert_eq!(
            rate(768_000).frame_bytes(u64::MAX),
            Err(Error::ConstantRateFrameIndexOverflow { frame: u64::MAX })
        );
    }

    #[test]
    fn precision_covers_the_finite_average() {
        for (bit_rate, precision) in [
            (1_500_000, 0),
            (768_000, 0),
            (256_000, 125),
            (128_000, 125),
            (113_100, 150),
        ] {
            assert_eq!(rate(bit_rate).precision(), precision, "{bit_rate} bit/s");
        }
        // 前 26 帧 35498 字节的平均码率 255 995.19 bit/s 落在 256 000 ± 125 内。
        let average = 35_498.0 * 8.0 / (26.0 * 2048.0 / 48_000.0);
        assert!((256_000.0_f64 - average).abs() <= 125.0);
    }
}
