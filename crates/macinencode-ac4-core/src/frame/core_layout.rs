//! M9 动态核心的全带布局。LFE 由单独的 mono_data(1) 传输，既不占矩阵列，也不计入表 55 的轨道数。

use super::{DYNAMIC_CORE_POSITIONS, MAX_DYNAMIC_AJOC_OBJECTS};
use crate::error::{Error, Result};

/// 同一节目全程使用的核心布局。数字表示全带核心列数，与重建对象数和参数带数无关。
/// 列序来自 ADR-0009 的样本核对，见 [`Self::positions`]。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum AjocCoreLayout {
    /// 左、右、中置、左后、右后。静态核心也用五列，但没有核心对象 OAMD。
    #[default]
    Five,
    /// 五路之后是左右顶中。
    Seven,
    /// 五路之后是左右顶前、左右顶后。
    Nine,
    /// 左、右、中置、左右侧方、左右顶前、左右顶后、左右后角。
    Eleven,
}

impl AjocCoreLayout {
    /// 按全带核心路数选择布局。
    ///
    /// # Errors
    ///
    /// 未支持的列数返回 [`Error::UnsupportedAjocCoreChannels`]。
    pub const fn new(channels: usize) -> Result<Self> {
        match channels {
            5 => Ok(Self::Five),
            7 => Ok(Self::Seven),
            9 => Ok(Self::Nine),
            11 => Ok(Self::Eleven),
            _ => Err(Error::UnsupportedAjocCoreChannels { channels }),
        }
    }

    /// 核心 OAMD 中全带对象的标准精度坐标，按 Qin_AJOC 列序排列。
    /// 这是十二份独立样本的固定网格，声像计算的扬声器目标另取自 TS 103 448。
    #[must_use]
    pub const fn positions(self) -> &'static [(u8, u8, i8)] {
        const SEVEN: [(u8, u8, i8); 7] = [
            (0, 0, 0),
            (62, 0, 0),
            (31, 0, 0),
            (0, 62, 0),
            (62, 62, 0),
            (0, 31, 15),
            (62, 31, 15),
        ];
        const NINE: [(u8, u8, i8); 9] = [
            (0, 0, 0),
            (62, 0, 0),
            (31, 0, 0),
            (0, 62, 0),
            (62, 62, 0),
            (0, 0, 15),
            (62, 0, 15),
            (0, 62, 15),
            (62, 62, 15),
        ];
        const ELEVEN: [(u8, u8, i8); 11] = [
            (0, 0, 0),
            (62, 0, 0),
            (31, 0, 0),
            (0, 31, 0),
            (62, 31, 0),
            (0, 0, 15),
            (62, 0, 15),
            (0, 62, 15),
            (62, 62, 15),
            (0, 62, 0),
            (62, 62, 0),
        ];
        match self {
            Self::Five => &DYNAMIC_CORE_POSITIONS,
            Self::Seven => &SEVEN,
            Self::Nine => &NINE,
            Self::Eleven => &ELEVEN,
        }
    }

    /// 全带声道数。
    #[must_use]
    pub const fn channels(self) -> usize {
        self.positions().len()
    }

    /// 单一 A-JOC 子流、仅动态对象时表 55 允许的最低等级。
    /// `TS103190-2:v1.3.1:6.3.2.2.3` 同时限制含对象的轨道数和重建对象数。
    /// 4–6 为保留值。20 个对象是编码器的输入预算。
    ///
    /// # Errors
    ///
    /// 不在 1–20 内时返回 [`Error::UnsupportedObjectCount`]。
    pub const fn minimum_md_compat(self, objects: usize) -> Result<u8> {
        if objects == 0 || objects > MAX_DYNAMIC_AJOC_OBJECTS {
            return Err(Error::UnsupportedObjectCount {
                objects,
                max: MAX_DYNAMIC_AJOC_OBJECTS,
            });
        }
        Ok(self.minimum_for_stream(objects))
    }

    // 编码预算只约束公开编码入口。TOC 的对象数字段还可表达更大值。
    pub(super) const fn minimum_for_stream(self, objects: usize) -> u8 {
        match (self.channels(), objects) {
            (..=6, ..=15) => 1,
            (..=8, ..=15) => 2,
            (..=10, ..=17) => 3,
            _ => 7,
        }
    }

    /// TOC 与 dac4 的 4 位核心数减一。枚举只允许 5、7、9 或 11。
    pub(crate) const fn count_code(self) -> u64 {
        self.channels().saturating_sub(1) as u64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_follow_tracks_as_well_as_objects() {
        for (n, expected) in [
            (5, [1, 3, 7]),
            (7, [2, 3, 7]),
            (9, [3, 3, 7]),
            (11, [7, 7, 7]),
        ] {
            let layout = AjocCoreLayout::new(n).unwrap();
            assert_eq!(layout.channels(), n);
            let [small, medium, large] = expected;
            for (count, min) in [
                (1, small),
                (15, small),
                (16, medium),
                (17, medium),
                (18, large),
                (20, large),
            ] {
                assert_eq!(layout.minimum_md_compat(count), Ok(min));
            }
            for count in [0, 21, usize::MAX] {
                assert_eq!(
                    layout.minimum_md_compat(count),
                    Err(Error::UnsupportedObjectCount {
                        objects: count,
                        max: 20
                    })
                );
            }
        }
        for channels in [0, 1, 2, 3, 4, 6, 8, 10, 12, 16, usize::MAX] {
            assert_eq!(
                AjocCoreLayout::new(channels),
                Err(Error::UnsupportedAjocCoreChannels { channels })
            );
        }
    }
}

#[cfg(test)]
mod signaling_tests {
    use super::super::{
        AjocDownmix, BitWriter, Layout, SequenceCounter, TocRate, ajoc_sample_info,
        dynamic_core_uses_aspx, write_toc,
    };
    use super::*;
    use crate::{EditWindow, RateControl, write_dynamic_ajoc_mp4};

    // 只检查边界与组轨。音频体占两字节，以零代替，不用作音频正确性证据。
    fn envelope(layout: AjocCoreLayout, level: u8, counter: u16) -> Result<Vec<u8>> {
        let mut toc = BitWriter::new(64)?;
        write_toc(
            &mut toc,
            SequenceCounter::new(counter)?,
            Layout::Ajoc {
                downmix: AjocDownmix::Dynamic,
                core_layout: layout,
                objects: 15,
                independent: true,
                lfe: false,
                md_compat: level,
            },
            &[6, 3],
            TocRate::Unspecified,
        )?;
        let mut frame = toc.finish()?;
        frame.extend([0, 4, 0, 0, 0, 0x20, 0x7c, 4, 0]);
        Ok(frame)
    }

    #[test]
    fn dynamic_track_requires_one_layout_even_if_the_level_fits_both() {
        let edit = EditWindow {
            delay: 0,
            samples: 2048,
        };
        for layout in [
            AjocCoreLayout::Five,
            AjocCoreLayout::Seven,
            AjocCoreLayout::Nine,
            AjocCoreLayout::Eleven,
        ] {
            let min = layout.minimum_md_compat(15).unwrap();
            for level in 0..=7 {
                let raw = envelope(layout, level, 0);
                if level == 4 || (matches!(level, 1..=3 | 7) && level >= min) {
                    let raw = raw.unwrap();
                    let info = ajoc_sample_info(&raw).unwrap();
                    assert_eq!((info.core_layout, info.md_compat), (layout, level));
                    // 未声明码率时这 4 位从 bit 65 开始。
                    assert_eq!((raw.get(8).unwrap() >> 3) & 15, layout.count_code() as u8);
                    assert!(
                        write_dynamic_ajoc_mp4(&[raw], edit, layout, 15, false, RateControl::Fixed)
                            .is_ok()
                    );
                } else {
                    assert_eq!(
                        raw,
                        Err(Error::UnsupportedMdCompat {
                            md_compat: level,
                            objects: 15,
                            minimum: min
                        })
                    );
                }
            }
            let other = if layout == AjocCoreLayout::Five {
                AjocCoreLayout::Nine
            } else {
                AjocCoreLayout::Five
            };
            let pair = [
                envelope(layout, 7, 0).unwrap(),
                envelope(other, 7, 1).unwrap(),
            ];
            assert_eq!(
                write_dynamic_ajoc_mp4(&pair, edit, layout, 15, false, RateControl::Fixed),
                Err(Error::AjocTrackCoreChannelsMismatch {
                    index: 1,
                    expected: layout.channels(),
                    found: other.channels()
                })
            );
        }
    }

    #[test]
    fn reject_unknown_width_and_skip_the_actual_activity_mask() {
        let mut raw = envelope(AjocCoreLayout::Eleven, 7, 0).unwrap();
        for code in 0_u8..=15 {
            let byte = raw.get_mut(8).unwrap();
            *byte = (*byte & 0x87) | (code << 3);
            assert_eq!(
                ajoc_sample_info(&raw).is_some(),
                matches!(code, 4 | 6 | 8 | 10)
            );
        }
        // 活动位 + 11 位掩码后才是 var_codec_mode。
        let layout = AjocCoreLayout::Eleven;
        assert_eq!(
            dynamic_core_uses_aspx(&[0x80, 0x08], false, layout),
            Some(true)
        );
        assert_eq!(dynamic_core_uses_aspx(&[0x80, 0x08], true, layout), None);
        assert_eq!(
            dynamic_core_uses_aspx(&[0x80, 0x08, 0, 0], true, layout),
            Some(true)
        );
        assert_eq!(dynamic_core_uses_aspx(&[0x80], false, layout), None);
    }
}

#[cfg(all(test, feature = "ajoc-tables"))]
mod writer_tests {
    use super::super::*;

    fn verify_order<const N: usize>(order: &[[usize; 2]]) {
        // 以零谱的比例因子标记列号。不能靠读端复用写入次序来检查置换。
        let core: [LongFrameSpectrum; N] =
            core::array::from_fn(|q| LongFrameSpectrum::zero(q.try_into().unwrap()));
        let mut w = BitWriter::new(512).unwrap();
        write_dynamic_core(&mut w, &core, true, None, None).unwrap();
        let written = w.bit_len();
        w.byte_align();
        let data = w.finish().unwrap();
        let mut r = TocReader::new(&data);
        assert_eq!(r.read(1), Some(0));
        for [left, right] in order {
            assert_eq!(r.read(1), Some(0));
            assert_eq!(r.read(7), Some(64));
            assert_eq!(r.read(7), Some(64));
            for &channel in [left, right] {
                assert_eq!(r.read(8), Some(channel));
                assert_eq!(r.read(1), Some(0));
            }
        }
        assert_eq!(r.read(1), Some(0)); // var_coding_config
        assert_eq!(r.read(1), Some(0));
        assert_eq!(r.read(7), Some(64));
        assert_eq!(r.read(7), Some(64));
        assert_eq!(r.read(9), Some(0));
        assert_eq!(r.read(9), Some(2));
        assert_eq!(r.read(8), Some(64)); // spec_frontend + C
        assert_eq!(r.read(9), Some(4));
        assert_eq!(r.position, written);
    }

    #[test]
    fn core_element_order_matches_the_independent_markers() {
        verify_order::<5>(&[[3, 4]]);
        verify_order::<7>(&[[3, 4], [5, 6]]);
        verify_order::<9>(&[[3, 4], [5, 6], [7, 8]]);
        verify_order::<11>(&[[3, 4], [5, 6], [7, 8], [9, 10]]);
    }

    #[test]
    fn reject_unimplemented_widths_and_static_expansion() {
        let oamd = dynamic_core_oamd(AjocCoreLayout::Five).unwrap();
        let core = |_| LongFrameSpectrum::zero(126);
        for mode in [AjocDownmix::Dynamic, AjocDownmix::Static] {
            let result = write_ajoc_frame(
                SequenceCounter::FIRST,
                mode,
                &core::array::from_fn(core),
                &[[[50; 23]; 6]; 5],
                &oamd,
                1024,
            );
            assert_eq!(
                result,
                Err(Error::UnsupportedAjocCoreChannels { channels: 6 })
            );
        }
        assert_eq!(
            write_ajoc_frame(
                SequenceCounter::FIRST,
                AjocDownmix::Static,
                &core::array::from_fn(core),
                &[[[50; 23]; 7]; 5],
                &oamd,
                1024
            ),
            Err(Error::UnsupportedAjocCoreChannels { channels: 7 })
        );
    }

    #[test]
    fn last_dry_column_is_checked_in_both_points_and_the_sparse_mask() {
        let first = [[[50; 23]; 11]];
        let mut last = first;
        *last
            .first_mut()
            .unwrap()
            .last_mut()
            .unwrap()
            .first_mut()
            .unwrap() = 60;
        let mut dry = AjocDryMatrix::dense(&first);
        dry.sparse = true;
        dry.second = Some(AjocSecondPoint {
            start: 16,
            rows: &last,
        });
        let plan = dry.plan(None).unwrap();
        let [
            ObjectCoding::Present {
                mask: Some(mask), ..
            },
        ] = plan.as_slice()
        else {
            panic!("应有稀疏掩码")
        };
        assert_eq!(mask.dry, core::array::from_fn(|i| i == 10));
        dry.absent = Some(&[true]);
        assert_eq!(
            dry.plan(None),
            Err(Error::AjocAbsentObjectNotSilent {
                point: 1,
                object: 0
            })
        );
    }
}
