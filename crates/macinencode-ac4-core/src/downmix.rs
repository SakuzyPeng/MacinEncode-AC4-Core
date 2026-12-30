//! A-JOC 静态核心与多路动态布局的固定声像分配（ADR-0008、ADR-0020）。
//!
//! 每个对象按 TS 103 448 的点声源声像（`TS103448:v1.1.1:5.2.2`，伪代码 3–6）渲染到所选布局，
//! 乘以输入轨迹在该采样的线性增益，再逐采样求和。输入轨迹由排块保证与 OAMD 的回放相同（ADR-0004 第 6 条）：
//! 位置只在块边界跳变，增益按所选步数约定渐变。
//!
//! 静态核心取声像增益，A-JOC 在每个上混对象的 OAMD 块中关闭 trim，使完整渲染采用同一电平约定。

use crate::ajoc::{
    PANNER_TARGETS_5_0, PANNER_TARGETS_7_0, PANNER_TARGETS_9_0, PANNER_TARGETS_11_0,
};
use crate::oamd::ObjectPosition;
use crate::scene::ObjectSchedule;
use core::f64::consts::FRAC_PI_2;

/// 静态下混的声道数，依次为 L、R、C、Ls、Rs，即核心与 dry 矩阵各列的顺序（ADR-0008 第 3 条）。
pub(crate) const CORE_CHANNELS: usize = crate::frame::AJOC_CORE_CHANNELS;

/// 伪代码 5、6 判断同一平面、同一排所用的容差 `epsilon`。
const EPSILON: f64 = 0.001;

/// 根据生成的 TS103448:v1.1.1 表 A.3、A.8、A.7、A.5 取声像目标，按核心列序。
pub(crate) fn targets<const N: usize>() -> &'static [[f64; 3]; N] {
    let rows: &[[f64; 3]] = match N {
        5 => &PANNER_TARGETS_5_0,
        7 => &PANNER_TARGETS_7_0,
        9 => &PANNER_TARGETS_9_0,
        11 => &PANNER_TARGETS_11_0,
        _ => unreachable!("编码器已核对核心布局"),
    };
    rows.try_into().expect("码表和核心列数一致")
}

#[cfg(test)]
pub(crate) fn pan_5_0(position: ObjectPosition) -> [f64; CORE_CHANNELS] {
    pan(position)
}

/// 对象位于标准精度坐标 `position` 时各路的声像增益 `panner_gain`（伪代码 3）。
/// 坐标为 `X = x / 62`、`Y = y / 62`、`Z = z / 15`。
pub(crate) fn pan<const N: usize>(position: ObjectPosition) -> [f64; N] {
    let targets = targets::<N>();
    let x = f64::from(position.x()) / 62.0;
    let y = f64::from(position.y()) / 62.0;
    let z = f64::from(position.z()) / 15.0;
    let mut gains = [0.0; N];
    for (gain, &[target_x, target_y, target_z]) in gains.iter_mut().zip(targets) {
        let plane = || {
            targets
                .iter()
                .filter(move |&&[_, _, other_z]| (other_z - target_z).abs() < EPSILON)
        };
        // 伪代码 4：全部扬声器所在的平面。
        let gain_z = axis_gain(target_z, targets.iter().map(|&[_, _, z]| z), z);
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
        Some(other) if other == position || sign(other - position) == sign(this - position) => 0.0,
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

/// 按输入轨迹给出各对象在核心各列的总增益。位置不变时复用上次算出的声像增益。
#[derive(Debug, Clone)]
pub(crate) struct StaticDownmix<const N: usize = CORE_CHANNELS> {
    pans: Vec<Option<(ObjectPosition, [f64; N])>>,
}

impl<const N: usize> StaticDownmix<N> {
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
    ) -> Option<[f64; N]> {
        let (gain, position) = schedule.trajectory(object, sample)?;
        let cached = self.pans.get_mut(object)?;
        let pan = match cached {
            Some((at, pan)) if *at == position => *pan,
            _ => {
                let pan = pan::<N>(position);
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
        // 网格正好命中扬声器时，其他声道的增益为零。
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

#[cfg(test)]
mod layout_tests {
    use super::*;

    #[test]
    fn each_external_core_marker_reaches_exactly_its_column() {
        fn check<const N: usize>() {
            let layout = crate::AjocCoreLayout::new(N).unwrap();
            for (expected, &(x, y, z)) in layout.positions().iter().enumerate() {
                let gains = pan::<N>(ObjectPosition::new(x, y, z).unwrap());
                for (channel, gain) in gains.iter().enumerate() {
                    assert_eq!(
                        *gain,
                        f64::from(channel == expected),
                        "{layout:?} {expected} -> {channel}"
                    );
                }
            }
        }
        check::<5>();
        check::<7>();
        check::<9>();
        check::<11>();
    }

    #[test]
    fn height_layer_preserves_energy_and_columns() {
        fn check<const N: usize>() {
            for x in [0, 8, 15, 16, 31, 46, 47, 50, 62] {
                for y in [0, 15, 16, 30, 31, 32, 46, 47, 62] {
                    for z in -15..=15 {
                        let gains = pan::<N>(ObjectPosition::new(x, y, z).unwrap());
                        assert!((gains.iter().map(|x| x * x).sum::<f64>() - 1.0).abs() < 1e-12);
                        let upper: f64 = gains
                            .iter()
                            .zip(targets::<N>())
                            .filter(|(_, xyz)| xyz.last() == Some(&1.0))
                            .map(|(v, _)| v * v)
                            .sum();
                        let expect = libm::sin(FRAC_PI_2 * f64::from(z.max(0)) / 15.0);
                        assert!((upper - expect * expect).abs() < 1e-12);
                    }
                }
            }
        }
        check::<7>();
        check::<9>();
        check::<11>();
    }
}
