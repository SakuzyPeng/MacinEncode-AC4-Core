//! M3 的静态 5.0 下混（ADR-0008 第 5 条）。
//!
//! 每个对象按 TS 103 448 的点声源声像（`TS103448:v1.1.1:5.2.2`，伪代码 3–6）渲染到表 A.3 的 L、R、C、Ls、Rs，
//! 乘以输入轨迹在该采样的线性增益，再逐采样求和。输入轨迹由排块保证与 OAMD 的回放相同（ADR-0004 第 6 条）：
//! 位置只在块边界跳变，增益按所选步数约定渐变。
//!
//! 按 ADR-0008 第 5 条，下混只用点声源声像，不含 TS 103 448 第 5.3 条的 trim。码流不带 trim 元数据时，
//! 该条的缺省 trim 会使 5.0 输出中偏后的对象衰减，最多 −3 dB，所以核心与参考渲染器的 5.0 输出在这些位置上不同。

#![cfg_attr(
    not(test),
    expect(dead_code, reason = "M3 编码器接入前只由测试调用（ADR-0008 第 5 条）")
)]

use crate::ajoc::PANNER_TARGETS_5_0;
use crate::oamd::ObjectPosition;
use crate::scene::ObjectSchedule;
use core::f64::consts::FRAC_PI_2;

/// 静态下混的声道数，依次为 L、R、C、Ls、Rs，即核心与 dry 矩阵各列的顺序（ADR-0008 第 3 条）。
pub(crate) const CORE_CHANNELS: usize = crate::frame::AJOC_CORE_CHANNELS;

/// 伪代码 5、6 判断同一平面、同一排所用的容差 `epsilon`。
const EPSILON: f64 = 0.001;

/// 对象位于标准精度坐标 `position` 时 5.0 各扬声器的声像增益 `panner_gain`（伪代码 3），顺序同 [`CORE_CHANNELS`]。
/// 坐标为 `X = x / 62`、`Y = y / 62`、`Z = z / 15`。
pub(crate) fn pan_5_0(position: ObjectPosition) -> [f64; CORE_CHANNELS] {
    let x = f64::from(position.x()) / 62.0;
    let y = f64::from(position.y()) / 62.0;
    let z = f64::from(position.z()) / 15.0;
    let mut gains = [0.0; CORE_CHANNELS];
    for (gain, &[target_x, target_y, target_z]) in gains.iter_mut().zip(&PANNER_TARGETS_5_0) {
        let plane = || {
            PANNER_TARGETS_5_0
                .iter()
                .filter(move |&&[_, _, other_z]| (other_z - target_z).abs() < EPSILON)
        };
        // 伪代码 4：全部扬声器所在的平面。
        let gain_z = axis_gain(target_z, PANNER_TARGETS_5_0.iter().map(|&[_, _, z]| z), z);
        // 伪代码 5：同一平面内的各排。
        let gain_y = axis_gain(target_y, plane().map(|&[_, y, _]| y), y);
        // 伪代码 6：同一平面、同一排内的扬声器。
        let row = plane()
            .filter(|&&[_, other_y, _]| (other_y - target_y).abs() < EPSILON)
            .map(|&[x, _, _]| x);
        let gain_x = axis_gain(target_x, row, x);
        *gain = gain_x * gain_y * gain_z;
    }
    gains
}

/// 伪代码 4–6 共用的单轴增益。`this` 是本扬声器在该轴的目标坐标，`others` 是参与比较的目标坐标，
/// `position` 是对象坐标。取对象另一侧最近的目标 `other`：没有时增益为 1，与本扬声器同侧时为 0，
/// 否则为 `cos((this − position) / (other − this) × π/2)`。
fn axis_gain(this: f64, others: impl Iterator<Item = f64>, position: f64) -> f64 {
    let other = if this >= position {
        others.filter(|&other| other < this).max_by(f64::total_cmp)
    } else {
        others.filter(|&other| other > this).min_by(f64::total_cmp)
    };
    match other {
        None => 1.0,
        Some(other) if sign(other - position) == sign(this - position) => 0.0,
        Some(other) => libm::cos((this - position) / (other - this) * FRAC_PI_2),
    }
}

/// `sign()`：正数 1、负数 −1、零 0。
fn sign(value: f64) -> i8 {
    if value > 0.0 {
        1
    } else if value < 0.0 {
        -1
    } else {
        0
    }
}

/// 按输入轨迹给出各对象在 5.0 各声道的总增益。位置不变时复用上次算出的声像增益。
#[derive(Debug, Clone)]
pub(crate) struct StaticDownmix {
    pans: Vec<Option<(ObjectPosition, [f64; CORE_CHANNELS])>>,
}

impl StaticDownmix {
    pub(crate) fn new(objects: usize) -> Self {
        Self {
            pans: vec![None; objects],
        }
    }

    /// 对象 `object` 在输入采样 `sample` 对各声道的增益：线性增益乘以声像增益。对象序号越界时返回 `None`。
    pub(crate) fn gains(
        &mut self,
        schedule: &ObjectSchedule,
        object: usize,
        sample: i64,
    ) -> Option<[f64; CORE_CHANNELS]> {
        let (gain, position) = schedule.trajectory(object, sample)?;
        let cached = self.pans.get_mut(object)?;
        let pan = match cached {
            Some((at, pan)) if *at == position => *pan,
            _ => {
                let pan = pan_5_0(position);
                *cached = Some((position, pan));
                pan
            }
        };
        Some(pan.map(|value| value * gain))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::{Event, GainRamps, ObjectMetadata, RoomPosition, Timeline};

    fn at(x: u8, y: u8, z: i8) -> ObjectPosition {
        ObjectPosition::new(x, y, z).expect("坐标在网格上")
    }

    /// 以下增益取自测试外的 `tools/check_ajoc_dry_quantization.py`，它按伪代码 5、6 另行实现了 z = 0 的声像。
    #[test]
    fn gains_match_the_independent_prototype() {
        let cases: [((u8, u8), [f64; CORE_CHANNELS]); 6] = [
            (
                (8, 0),
                [0.918_957_811_620_231, 0.0, 0.394_355_855_113_319, 0.0, 0.0],
            ),
            (
                (59, 25),
                [
                    0.0,
                    0.295_910_964_531_106,
                    0.045_331_892_378_685,
                    0.072_450_765_143_016,
                    0.951_384_573_783_825,
                ],
            ),
            (
                (20, 10),
                [
                    0.462_497_892_491_647,
                    0.0,
                    0.742_009_234_851_067,
                    0.424_322_128_747_375,
                    0.235_517_994_836_519,
                ],
            ),
            (
                (40, 45),
                [0.0, 0.0, 0.0, 0.528_964_010_326_962, 0.848_644_257_494_751],
            ),
            (
                (15, 31),
                [0.0, 0.0, 0.0, 0.928_652_999_572_262, 0.370_949_600_869_768],
            ),
            (
                (47, 16),
                [
                    0.0,
                    0.499_358_253_585_526,
                    0.474_675_415_580_644,
                    0.268_861_595_135_929,
                    0.673_080_995_928_663,
                ],
            ),
        ];
        for ((x, y), expected) in cases {
            for (gain, want) in pan_5_0(at(x, y, 0)).iter().zip(&expected) {
                assert!((gain - want).abs() < 1e-12, "({x}, {y})：{gain} 与 {want}");
            }
        }
    }

    /// 每个扬声器的目标位置只由该扬声器发声；平方和为 1（`TS103448:v1.1.1:5.2.2.3` 的注 2）；
    /// 所有目标都在 Z = 0，Z 不影响增益。
    #[test]
    fn speaker_positions_select_one_speaker_and_power_is_preserved() {
        let speakers = [(0, 0), (62, 0), (31, 0), (0, 31), (62, 31)];
        for (channel, (x, y)) in speakers.into_iter().enumerate() {
            for (other, gain) in pan_5_0(at(x, y, 0)).iter().enumerate() {
                let want = if other == channel { 1.0 } else { 0.0 };
                assert!(
                    (gain - want).abs() < 1e-15,
                    "扬声器 {channel} 在声道 {other} 的增益 {gain}"
                );
            }
        }
        for x in 0..=62 {
            for y in 0..=62 {
                let gains = pan_5_0(at(x, y, 0));
                let power: f64 = gains.iter().map(|g| g * g).sum();
                assert!((power - 1.0).abs() < 1e-12, "({x}, {y}) 的平方和 {power}");
                for z in [-15, -7, 1, 15] {
                    assert_eq!(pan_5_0(at(x, y, z)), gains);
                }
            }
        }
    }

    /// 在环绕排之后，只有 Ls 和 Rs 发声。
    #[test]
    fn positions_behind_the_surrounds_use_only_the_rear_row() {
        for y in 32..=62 {
            let [left, right, centre, ..] = pan_5_0(at(20, y, 0));
            assert_eq!([left, right, centre], [0.0; 3]);
        }
    }

    /// 增益沿输入轨迹，位置跳变后改用新的声像增益。
    #[test]
    fn gains_follow_the_trajectory_and_refresh_the_pan() {
        let object = ObjectMetadata {
            position: Timeline {
                initial: RoomPosition {
                    x: -1.0,
                    y: 1.0,
                    z: 0.0,
                },
                events: vec![Event {
                    sample: 64,
                    duration: 0,
                    target: RoomPosition {
                        x: 1.0,
                        y: 0.0,
                        z: 0.0,
                    },
                }],
            },
            gain_db: Timeline {
                initial: -6.0,
                events: Vec::new(),
            },
        };
        let schedule =
            ObjectSchedule::with_object_limit(&[object], GainRamps::Reject, 15).expect("应能排块");
        let mut downmix = StaticDownmix::new(1);
        let half = libm::pow(10.0, -6.0 / 20.0);
        // cos(π/2) 在浮点下约为 6 × 10⁻¹⁷，相邻扬声器因此有可忽略的残余增益，与伪代码逐字计算的结果相同。
        let close = |got: [f64; CORE_CHANNELS], want: [f64; CORE_CHANNELS]| {
            got.iter().zip(&want).all(|(g, w)| (g - w).abs() < 1e-15)
        };
        let before = downmix.gains(&schedule, 0, 63).expect("对象存在");
        assert!(close(before, [half, 0.0, 0.0, 0.0, 0.0]), "{before:?}");
        // 输入坐标 (1, 0, 0) 对应 AC-4 的 (1, 0.5, 0)，即 Rs。
        let after = downmix.gains(&schedule, 0, 64).expect("对象存在");
        assert_eq!(after, pan_5_0(at(62, 31, 0)).map(|g| g * half));
        assert_eq!(downmix.gains(&schedule, 1, 0), None);
    }
}
