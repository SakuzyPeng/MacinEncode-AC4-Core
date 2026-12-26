//! 动态核心受测播放器的静态结果。依据为 M9-8 的本地解码记录，见 ADR-0024。
//! 表 55 的编码等级校验独立进行。播放记录不会更改等级、路数或对象数。

use crate::{AjocCoreLayout, AjocDownmix};
use core::fmt;

/// 目标固定了播放器版本、输出方式和已测试的封装范围。
/// DRP 4.3.0.19350 使用 5.1 输出，AC41 和 MP4 须同时通过。
/// ICLForge 5b4d9cd 检查从两种封装提取的相同原始帧，使用混音前的分路 PCM。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaybackTarget {
    Drp43Default,
    Drp43Core,
    Drp43Objects,
    IclForgeCore,
    IclForgeObjects,
}

impl PlaybackTarget {
    /// 拓扑检查以外，按整片采样数和第二个独立帧的零基序号检查直接起播。
    /// 只对 DRP 4.3 的显式对象模式使用实测的编辑长度与起播限制，见 ADR-0024。
    /// 无第二个入口时传入 None。其他目标保持原来的时间线。
    ///
    /// # Errors
    ///
    /// DRP 显式对象模式可能截短 MP4 时返回 [`DrpObjectDuration`](crate::Error::DrpObjectDuration) 错误。
    /// 缺少第二个入口或可供起播的区间短于已验证的标记下限时返回
    /// [`DrpObjectStartup`](crate::Error::DrpObjectStartup) 错误。
    pub fn check_timing(self, input_samples: u64, second_entry: Option<u64>) -> crate::Result<()> {
        if self != Self::Drp43Objects || input_samples == 0 {
            return Ok(());
        }
        if !input_samples.is_multiple_of(32) {
            return Err(crate::Error::DrpObjectDuration {
                input_samples,
                rendered_samples: input_samples.saturating_sub(input_samples % 32),
            });
        }
        // 对象元数据的节目原点在第 1 帧。入口顺延后，DRP 直接渲染的第一个可识别标记也顺延。
        let remaining = second_entry
            .and_then(|k| k.checked_sub(1))
            .and_then(|blocks| blocks.checked_mul(crate::FRAME_LENGTH as u64))
            .map_or(0, |start| input_samples.saturating_sub(start));
        let required = if second_entry == Some(1) { 1088 } else { 992 };
        if remaining < required {
            return Err(crate::Error::DrpObjectStartup {
                input_samples,
                second_entry,
                remaining,
                required,
            });
        }
        Ok(())
    }
}

/// 播放证据的状态。只有完整保留测试标记的有声输出允许作为显式目标。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaybackStatus {
    Audible,
    Silent,
    MissingMarkers,
    DecodeFailed,
    Unverified,
}

impl fmt::Display for PlaybackTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Drp43Default => "DRP 4.3.0.19350 default (5.1)",
            Self::Drp43Core => "DRP 4.3.0.19350 core (5.1)",
            Self::Drp43Objects => "DRP 4.3.0.19350 objects (5.1)",
            Self::IclForgeCore => "ICLForge 5b4d9cd core PCM",
            Self::IclForgeObjects => "ICLForge 5b4d9cd object PCM",
        })
    }
}

impl fmt::Display for PlaybackStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Audible => "audible",
            Self::Silent => "silent",
            Self::MissingMarkers => "missing markers",
            Self::DecodeFailed => "decode failed",
            Self::Unverified => "unverified",
        })
    }
}

/// 播放记录按实际写入的全带布局、对象数、等级、核心模式及 LFE 查询。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AjocPlayback {
    pub downmix: AjocDownmix,
    pub layout: AjocCoreLayout,
    pub objects: usize,
    pub md_compat: u8,
    pub aspx: bool,
    pub lfe: bool,
}

impl AjocPlayback {
    /// 查找相同拓扑的实解记录。只表示该版本对测试节目的兼容性，不能保证任意素材的听感或分离度。
    #[must_use]
    pub const fn status(self, target: PlaybackTarget) -> PlaybackStatus {
        if !matches!(self.downmix, AjocDownmix::Dynamic) {
            return PlaybackStatus::Unverified;
        }
        // 只折叠四种 SIMPLE/A-SPX × 有无 LFE 同时得到一致结果的行。
        // 逐行核对见 docs/verification/m9/targets.py。大于 20 的输入和保留等级 5、6 均无记录。
        let measured = matches!(
            (self.layout.channels(), self.objects, self.md_compat),
            (5, 1..=15, 1)
                | (5 | 7, 1..=15, 2)
                | (5 | 7 | 9, 1..=17, 3)
                | (5 | 7 | 9 | 11, 1..=20, 4 | 7)
        );
        if !measured {
            return PlaybackStatus::Unverified;
        }
        match (target, self.md_compat) {
            (PlaybackTarget::IclForgeCore | PlaybackTarget::IclForgeObjects, _) => {
                PlaybackStatus::Audible
            }
            (_, 7) | (PlaybackTarget::Drp43Default, 4) => PlaybackStatus::Silent,
            _ => PlaybackStatus::Audible,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn explicit_objects_check_edit_duration_and_early_access_points() {
        use crate::Error;
        let objects = PlaybackTarget::Drp43Objects;
        for target in [
            PlaybackTarget::Drp43Default,
            PlaybackTarget::Drp43Core,
            PlaybackTarget::IclForgeCore,
            PlaybackTarget::IclForgeObjects,
        ] {
            assert_eq!(target.check_timing(705, None), Ok(()));
        }
        for n in [705, 1057, 2049, 2079, 2753, u64::MAX] {
            assert!(
                matches!(objects.check_timing(n,Some(1)),Err(Error::DrpObjectDuration{input_samples,rendered_samples}) if input_samples==n && rendered_samples==n & !31)
            );
        }
        for (second, good) in [(1, 1088_u64), (2, 3040), (3, 5088)] {
            assert_eq!(objects.check_timing(good, Some(second)), Ok(()));
            assert!(matches!(
                objects.check_timing(good.saturating_sub(32), Some(second)),
                Err(Error::DrpObjectStartup { .. })
            ));
        }
        for invalid in [None, Some(0), Some(8), Some(u64::MAX)] {
            assert!(matches!(
                objects.check_timing(4096, invalid),
                Err(Error::DrpObjectStartup { remaining: 0, .. })
            ));
        }
    }

    #[test]
    fn measured_topologies_and_unknown_cases_are_separate() {
        use PlaybackStatus::{Audible, Silent, Unverified};
        use PlaybackTarget::{
            Drp43Core, Drp43Default, Drp43Objects, IclForgeCore, IclForgeObjects,
        };
        let mut counts = [0_usize; 3];
        for layout in [
            AjocCoreLayout::Five,
            AjocCoreLayout::Seven,
            AjocCoreLayout::Nine,
            AjocCoreLayout::Eleven,
        ] {
            for objects in 0..=21 {
                for md_compat in 0..=8 {
                    for aspx in [false, true] {
                        for lfe in [false, true] {
                            let profile = AjocPlayback {
                                downmix: AjocDownmix::Dynamic,
                                layout,
                                objects,
                                md_compat,
                                aspx,
                                lfe,
                            };
                            let measured = layout.minimum_md_compat(objects).is_ok_and(|limit| {
                                md_compat == 4
                                    || (matches!(md_compat, 1 | 2 | 3 | 7) && md_compat >= limit)
                            });
                            if !measured {
                                for target in [
                                    Drp43Core,
                                    Drp43Default,
                                    Drp43Objects,
                                    IclForgeCore,
                                    IclForgeObjects,
                                ] {
                                    assert_eq!(profile.status(target), Unverified);
                                }
                                continue;
                            }
                            let [regular, reserved, high] = &mut counts;
                            match md_compat {
                                4 => *reserved = reserved.saturating_add(1),
                                7 => *high = high.saturating_add(1),
                                _ => *regular = regular.saturating_add(1),
                            }
                            for target in [IclForgeCore, IclForgeObjects] {
                                assert_eq!(profile.status(target), Audible);
                            }
                            for target in [Drp43Core, Drp43Default, Drp43Objects] {
                                let status = if md_compat == 7
                                    || (md_compat == 4 && target == Drp43Default)
                                {
                                    Silent
                                } else {
                                    Audible
                                };
                                assert_eq!(profile.status(target), status);
                                let old = AjocPlayback {
                                    downmix: AjocDownmix::Static,
                                    ..profile
                                };
                                assert_eq!(old.status(target), Unverified);
                            }
                        }
                    }
                }
            }
        }
        assert_eq!(counts, [384, 320, 320]);
    }
}
