//! M3 的 dry 矩阵估计（ADR-0008 第 6 条）。
//!
//! 对未编码的 5.0 下混 x 和增益前的对象本体 s 连续做 QMF 分析。第 k 帧参数的 32 个时隙依次送入输入采样
//! `[k × 2048 − 736, (k + 1) × 2048 − 736)`，由调用方截取。每个参数带（表 28 的 23 带划分）在全部时隙和子带上累加
//! `R_xx = Σ Re(x xᴴ)`、`R_sx = Σ Re(s xᴴ)`，令 `T = tr(R_xx)`：
//!
//! - `T = 0` 时该带全部写细量化索引 50；
//! - 独占核心声道的对象在该列有能量时用单列解，避免其他声道的能量压低弱对象；其余对象解 `(R_xx / T + λI) Cᵀ = (R_sx / T)ᵀ`，`λ = 0.001`，各系数取表 30 的最近级，超出两端取端点，等距取较小索引。
//!
//! 矩阵的列按核心声道 L、R、C、Ls、Rs 排列（ADR-0008 编码器输出的定向复测）。以上估计方法是工程选择，规范只规定解码端如何使用参数。

use crate::ajoc::{AJOC_NUM_BANDS, AJOC_SUBBAND_BANDS, FINE_DRY_ZERO, nearest_fine_dry_index};
use crate::downmix::{CORE_CHANNELS, pan_5_0};
use crate::mdct::Complex;
use crate::oamd::ObjectGain;
use crate::qmf::{HISTORY, QMF_SUBBANDS, QmfAnalysis};
use crate::scene::ObjectSchedule;

/// 参数带数：`ajoc_num_bands_code = 0`（表 78）。
pub(crate) const PARAMETER_BANDS: usize = crate::frame::AJOC_PARAMETER_BANDS;

/// 每帧参数所用的新采样数，即 32 个 QMF 时隙（表 189）。
pub(crate) const PARAMETER_WINDOW: usize = 2048;

/// 按迹归一化后的正则化参数 λ（ADR-0008 第 6 条的工程参数）。
pub(crate) const REGULARIZATION: f64 = 0.001;

const _: () = assert!(PARAMETER_WINDOW.is_multiple_of(QMF_SUBBANDS));

/// 一个对象一帧的 dry 参数：每路核心声道、每个参数带一个细量化索引。
pub(crate) type DryRow = crate::frame::AjocDryRow;

type Matrix = [[f64; CORE_CHANNELS]; CORE_CHANNELS];
type Vector = [f64; CORE_CHANNELS];

/// 分析窗和滤波器历史中，一个对象只送往这一核心声道，且该声道只接收这个对象。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ExclusiveChannel {
    pub(crate) channel: usize,
    pub(crate) fixed_gain: Option<ObjectGain>,
}

/// 计算每个对象在当前参数窗中可单独恢复的核心声道。位置跳变前的 QMF 历史也参与判定。
pub(crate) fn exclusive_channels(
    schedule: &ObjectSchedule,
    window_start: i64,
    input_samples: u64,
) -> Vec<Option<ExclusiveChannel>> {
    // 首尾补零没有声道路由。整个窗只含补零时所有带的能量为零。
    let last_input = i64::try_from(input_samples.saturating_sub(1)).unwrap_or(i64::MAX);
    let first = window_start
        .saturating_sub(HISTORY as i64)
        .clamp(0, last_input);
    let last = window_start
        .saturating_add((PARAMETER_WINDOW - 1) as i64)
        .clamp(0, last_input);
    let mut contributors = [0_usize; CORE_CHANNELS];
    let candidates: Vec<_> = schedule
        .window_properties(first, last)
        .map(|(positions, gain)| {
            if gain == Some(ObjectGain::SILENT) {
                return None;
            }
            let mut used = [false; CORE_CHANNELS];
            for position in positions {
                for (active, pan) in used.iter_mut().zip(pan_5_0(position)) {
                    *active |= pan != 0.0;
                }
            }
            for (count, active) in contributors.iter_mut().zip(used) {
                if active {
                    *count = count.saturating_add(1);
                }
            }
            let mut active = used.iter().enumerate().filter(|&(_, &used)| used);
            let (channel, _) = active.next()?;
            active.next().is_none().then_some(ExclusiveChannel {
                channel,
                fixed_gain: gain,
            })
        })
        .collect();
    candidates
        .into_iter()
        .map(|route| route.filter(|r| contributors.get(r.channel) == Some(&1)))
        .collect()
}

/// 跨帧保留 QMF 状态的估计器。由零状态开始，等价于在首帧参数窗之前补零。
#[derive(Debug, Clone)]
pub(crate) struct DryMatrixEstimator {
    downmix: Vec<QmfAnalysis>,
    objects: Vec<QmfAnalysis>,
    /// 各 QMF 子带所属的参数带。
    bands: [u8; QMF_SUBBANDS],
}

impl DryMatrixEstimator {
    pub(crate) fn new(objects: usize) -> Self {
        const {
            assert!(AJOC_NUM_BANDS[0] == PARAMETER_BANDS);
        }
        let [bands, ..] = AJOC_SUBBAND_BANDS;
        Self {
            downmix: vec![QmfAnalysis::new(); CORE_CHANNELS],
            objects: vec![QmfAnalysis::new(); objects],
            bands,
        }
    }

    /// 送入一帧参数窗：`downmix` 依次为 L、R、C、Ls、Rs 的下混，`objects` 按对象顺序给出增益前的本体，
    /// 单位相同。返回每个对象的 dry 索引。
    ///
    /// # Panics
    ///
    /// `objects` 的个数与构造时不同。调用方按同一对象表构造和送入。
    pub(crate) fn frame(
        &mut self,
        downmix: &[Box<[f64; PARAMETER_WINDOW]>; CORE_CHANNELS],
        objects: &[Box<[f64; PARAMETER_WINDOW]>],
        exclusive: &[Option<ExclusiveChannel>],
    ) -> Vec<DryRow> {
        assert_eq!(objects.len(), self.objects.len(), "对象数与构造时相同");
        assert_eq!(exclusive.len(), objects.len(), "每个对象对应一路路由说明");
        let mut xx = vec![[[0.0; CORE_CHANNELS]; CORE_CHANNELS]; PARAMETER_BANDS];
        let mut sx = vec![vec![[0.0; CORE_CHANNELS]; PARAMETER_BANDS]; objects.len()];
        let mut x = [[Complex::ZERO; QMF_SUBBANDS]; CORE_CHANNELS];
        for slot in 0..PARAMETER_WINDOW / QMF_SUBBANDS {
            for ((analysis, input), out) in self.downmix.iter_mut().zip(downmix).zip(&mut x) {
                *out = analysis.slot(slot_samples(input, slot));
            }
            for (sb, &band) in self.bands.iter().enumerate() {
                let column = x.map(|subbands| *subbands.get(sb).expect("64 个子带"));
                let moments = xx
                    .get_mut(usize::from(band))
                    .expect("表 28 的参数带小于 23");
                for (row, xi) in moments.iter_mut().zip(&column) {
                    for (entry, xj) in row.iter_mut().zip(&column) {
                        *entry += real_product(*xi, *xj);
                    }
                }
            }
            for ((analysis, input), moments) in self.objects.iter_mut().zip(objects).zip(&mut sx) {
                let s = analysis.slot(slot_samples(input, slot));
                for (sb, &band) in self.bands.iter().enumerate() {
                    let value = *s.get(sb).expect("64 个子带");
                    let row = moments.get_mut(usize::from(band)).expect("参数带小于 23");
                    for (entry, xs) in row.iter_mut().zip(&x) {
                        *entry += real_product(value, *xs.get(sb).expect("64 个子带"));
                    }
                }
            }
        }
        let mut rows = vec![[[FINE_DRY_ZERO; PARAMETER_BANDS]; CORE_CHANNELS]; objects.len()];
        for (band, moments) in xx.iter().enumerate() {
            let trace: f64 = moments
                .iter()
                .enumerate()
                .map(|(i, row)| *row.get(i).expect("方阵"))
                .sum();
            if trace == 0.0 {
                continue;
            }
            let normalized = normalized_system(moments, trace);
            for ((row, cross), &route) in rows.iter_mut().zip(&sx).zip(exclusive) {
                let cross = cross.get(band).expect("参数带");
                if let Some(route) = route {
                    let channel = route.channel;
                    let power = entry(moments, channel, channel);
                    if power > 0.0 {
                        // 该列 x = g·s。增益在窗中变化时，以实际二阶矩求单列最小二乘解。
                        let reciprocal = route.fixed_gain.map_or_else(
                            || cross.get(channel).expect("核心声道") / power,
                            |gain| 1.0 / gain.linear(),
                        );
                        let index = nearest_fine_dry_index(reciprocal / (1.0 + REGULARIZATION));
                        *row.get_mut(channel)
                            .and_then(|bands| bands.get_mut(band))
                            .expect("核心声道和参数带") = index;
                    }
                    continue;
                }
                let target = cross.map(|value| value / trace);
                let coefficients = solve_positive_definite(&normalized, &target);
                for (channel, value) in row.iter_mut().zip(coefficients) {
                    *channel.get_mut(band).expect("参数带") = nearest_fine_dry_index(value);
                }
            }
        }
        rows
    }
}

/// 参数窗中第 `slot` 个时隙的 64 个新采样。
fn slot_samples(window: &[f64; PARAMETER_WINDOW], slot: usize) -> &[f64; QMF_SUBBANDS] {
    let (slots, _) = window.as_chunks::<QMF_SUBBANDS>();
    slots.get(slot).expect("每帧 32 个时隙")
}

/// `Re(a · conj(b))`。
fn real_product(a: Complex, b: Complex) -> f64 {
    a.re * b.re + a.im * b.im
}

/// `R_xx / T + λI`。
fn normalized_system(moments: &Matrix, trace: f64) -> Matrix {
    let mut system = moments.map(|row| row.map(|value| value / trace));
    for (index, row) in system.iter_mut().enumerate() {
        *row.get_mut(index).expect("方阵") += REGULARIZATION;
    }
    system
}

fn entry(matrix: &Matrix, row: usize, column: usize) -> f64 {
    *matrix
        .get(row)
        .and_then(|row| row.get(column))
        .expect("下标小于 5")
}

/// 用 Cholesky 分解 `A = L Lᵀ` 解 `A c = b`。`A` 对称且对角线已加 λ，因而正定，主元为正。
fn solve_positive_definite(system: &Matrix, target: &Vector) -> Vector {
    let mut lower = [[0.0; CORE_CHANNELS]; CORE_CHANNELS];
    for i in 0..CORE_CHANNELS {
        for j in 0..=i {
            let sum: f64 = (0..j)
                .map(|k| entry(&lower, i, k) * entry(&lower, j, k))
                .sum();
            let value = if i == j {
                libm::sqrt(entry(system, i, i) - sum)
            } else {
                (entry(system, i, j) - sum) / entry(&lower, j, j)
            };
            *lower
                .get_mut(i)
                .and_then(|row| row.get_mut(j))
                .expect("下标小于 5") = value;
        }
    }
    let mut forward = [0.0; CORE_CHANNELS];
    for i in 0..CORE_CHANNELS {
        let sum: f64 = (0..i)
            .map(|k| entry(&lower, i, k) * forward.get(k).expect("下标小于 5"))
            .sum();
        *forward.get_mut(i).expect("下标小于 5") =
            (target.get(i).expect("下标小于 5") - sum) / entry(&lower, i, i);
    }
    let mut solution = [0.0; CORE_CHANNELS];
    for i in (0..CORE_CHANNELS).rev() {
        let sum: f64 = (0..CORE_CHANNELS)
            .filter(|&k| k > i)
            .map(|k| entry(&lower, k, i) * solution.get(k).expect("下标小于 5"))
            .sum();
        *solution.get_mut(i).expect("下标小于 5") =
            (forward.get(i).expect("下标小于 5") - sum) / entry(&lower, i, i);
    }
    solution
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::downmix::pan_5_0;
    use crate::oamd::ObjectPosition;
    use core::f64::consts::PI;

    /// 子带 `subband` 中心频率的正弦，从输入采样 `first` 起取一帧参数窗。
    fn tone(subband: usize, first: usize) -> Box<[f64; PARAMETER_WINDOW]> {
        let frequency = 375.0 * (subband as f64 + 0.5);
        Box::new(core::array::from_fn(|n| {
            let time = (first.saturating_add(n)) as f64 / 48_000.0;
            0.5 * libm::sin(2.0 * PI * frequency * time)
        }))
    }

    /// 按声像增益和线性增益把对象混成 5.0。
    fn mix(
        objects: &[(&[f64; PARAMETER_WINDOW], [f64; CORE_CHANNELS])],
    ) -> [Box<[f64; PARAMETER_WINDOW]>; CORE_CHANNELS] {
        core::array::from_fn(|channel| {
            Box::new(core::array::from_fn(|n| {
                objects
                    .iter()
                    .map(|(essence, gains)| {
                        essence.get(n).expect("采样") * gains.get(channel).expect("声道")
                    })
                    .sum()
            }))
        })
    }

    fn at(x: u8, y: u8) -> ObjectPosition {
        ObjectPosition::new(x, y, 0).expect("坐标在网格上")
    }

    /// 第 `frames` 帧的估计结果，前面的帧使 QMF 进入稳态。
    fn steady(objects: &[(usize, [f64; CORE_CHANNELS])], frames: usize) -> Vec<DryRow> {
        let mut estimator = DryMatrixEstimator::new(objects.len());
        let mut rows = Vec::new();
        for k in 0..frames {
            let first = k.saturating_mul(PARAMETER_WINDOW);
            let essences: Vec<_> = objects
                .iter()
                .map(|&(subband, _)| tone(subband, first))
                .collect();
            let mixed: Vec<_> = essences
                .iter()
                .zip(objects)
                .map(|(essence, &(_, gains))| (&**essence, gains))
                .collect();
            rows = estimator.frame(&mix(&mixed), &essences, &vec![None; objects.len()]);
        }
        rows
    }

    /// 独占参数带时，解为 `p / (a (1 + λ))`。(59, 25)、0 dB 的预期索引取自测试外的
    /// `tools/check_ajoc_dry_quantization.py`；+6 dB 时中置系数为 1/(1.995 × 1.001)，最近级为索引 55。
    #[test]
    fn an_isolated_object_gets_the_analytic_indices() {
        // 子带 44 位于参数带 21（子带 41–47）中间，相邻子带的泄漏仍在该带内。
        let band = 21;
        let rows = steady(&[(44, pan_5_0(at(59, 25)))], 3);
        let [row] = rows.as_slice() else {
            panic!("一个对象")
        };
        let indices: Vec<u8> = row
            .iter()
            .map(|channel| *channel.get(band).expect("参数带"))
            .collect();
        assert_eq!(indices, [50, 53, 50, 51, 59]);

        let louder = pan_5_0(at(31, 0)).map(|g| g * libm::pow(10.0, 6.0 / 20.0));
        let rows = steady(&[(44, louder)], 3);
        let [row] = rows.as_slice() else {
            panic!("一个对象")
        };
        let indices: Vec<u8> = row
            .iter()
            .map(|channel| *channel.get(band).expect("参数带"))
            .collect();
        assert_eq!(indices, [50, 50, 55, 50, 50]);
    }

    /// 五个对象各在一个扬声器、各占一个参数带：在自己的带内取单位系数的最近级 60，其余列为 50；
    /// 在其他对象的带内整行为 50。核心声道顺序因此决定了矩阵的列。
    #[test]
    fn speaker_anchors_form_a_permutation() {
        let speakers = [(0, 0), (62, 0), (31, 0), (0, 31), (62, 31)];
        // 参数带 16–20 的中间子带。
        let subbands = [21, 24, 27, 32, 37];
        let objects: Vec<_> = subbands
            .iter()
            .zip(speakers)
            .map(|(&subband, (x, y))| (subband, pan_5_0(at(x, y))))
            .collect();
        let rows = steady(&objects, 3);
        for (object, row) in rows.iter().enumerate() {
            for (other, band) in (16..=20).enumerate() {
                for (channel, values) in row.iter().enumerate() {
                    let want = if other == object && channel == object {
                        60
                    } else {
                        50
                    };
                    assert_eq!(
                        *values.get(band).expect("参数带"),
                        want,
                        "对象 {object} 带 {band} 列 {channel}"
                    );
                }
            }
        }
    }

    fn front_object(x: f64) -> crate::scene::ObjectMetadata {
        use crate::scene::{ObjectMetadata, RoomPosition, Timeline};
        ObjectMetadata {
            position: Timeline::fixed(RoomPosition { x, y: 1.0, z: 0.0 }),
            gain_db: Timeline::fixed(0.0),
        }
    }

    #[test]
    fn weak_separate_channel_survives_a_loud_object_in_the_same_band() {
        let metadata = [front_object(-1.0), front_object(1.0)];
        let schedule =
            ObjectSchedule::new(&metadata, crate::scene::GainRamps::Reject).expect("左右前");
        let routes = exclusive_channels(&schedule, 0, PARAMETER_WINDOW as u64);
        let mut estimator = DryMatrixEstimator::new(2);
        let window = |amplitude: f64, phase: f64| {
            Box::new(core::array::from_fn(|n| {
                amplitude * libm::sin(2.0 * PI * 4500.0 * n as f64 / 48_000.0 + phase)
            }))
        };
        // 相位相同或正交时，两个物理声道都各自完整保留对应对象。
        for phase in [0.0, PI / 2.0] {
            let objects = [window(16000.0, 0.0), window(80.0, phase)];
            let [left, right] = &objects;
            let core = mix(&[
                (left, [1.0, 0.0, 0.0, 0.0, 0.0]),
                (right, [0.0, 1.0, 0.0, 0.0, 0.0]),
            ]);
            let rows = estimator.frame(&core, &objects, &routes);
            for (object, row) in rows.iter().enumerate() {
                assert_eq!(
                    row.map(|bands| *bands.get(11).expect("4500 Hz 所在的带")),
                    core::array::from_fn(|channel| if object == channel { 60 } else { 50 })
                );
            }
        }
    }

    #[test]
    fn exclusive_channel_checks_head_and_tail_of_the_qmf_support() {
        use crate::scene::{Event, GainRamps, RoomPosition};
        let left = front_object(-1.0);
        let mut moving = left.clone();
        for (sample, x) in [(4096, 1.0), (8192, -1.0)] {
            moving.position.events.push(Event {
                sample,
                duration: 0,
                target: RoomPosition { x, y: 1.0, z: 0.0 },
            });
        }
        let schedule =
            ObjectSchedule::new(&[left, moving], GainRamps::Reject).expect("两个跳变合法");
        let separate = [0, 1].map(|channel| {
            Some(ExclusiveChannel {
                channel,
                fixed_gain: Some(ObjectGain::UNITY),
            })
        });
        assert_eq!(exclusive_channels(&schedule, 4096 + 575, 10000), [None; 2]);
        assert_eq!(exclusive_channels(&schedule, 4096 + 576, 10000), separate);
        assert_eq!(exclusive_channels(&schedule, 8192 - 2048, 10000), separate);
        assert_eq!(exclusive_channels(&schedule, 8192 - 2047, 10000), [None; 2]);
    }

    #[test]
    fn zero_padding_has_no_routing_history_before_a_sample_zero_event() {
        use crate::scene::{Event, GainRamps, RoomPosition};
        let left = front_object(-1.0);
        let mut right = left.clone();
        right.position.events.push(Event {
            sample: 0,
            duration: 0,
            target: RoomPosition {
                x: 1.0,
                y: 1.0,
                z: 0.0,
            },
        });
        let schedule = ObjectSchedule::new(&[left, right], GainRamps::Reject).unwrap();
        assert_eq!(
            exclusive_channels(&schedule, -736, 1),
            [0, 1].map(|channel| Some(ExclusiveChannel {
                channel,
                fixed_gain: Some(ObjectGain::UNITY)
            }))
        );
    }

    #[test]
    fn gain_ramp_after_the_last_pcm_sample_does_not_change_its_route() {
        use crate::scene::{Event, GainRamps};
        let mut object = front_object(0.0);
        object.gain_db.initial = 12.0;
        object.gain_db.events.push(Event {
            sample: 1023,
            duration: 32,
            target: 0.0,
        });
        let schedule = ObjectSchedule::new(&[object], GainRamps::RPlusOneSteps).unwrap();
        let only = exclusive_channels(&schedule, 0, 1024);
        assert_eq!(
            only,
            [Some(ExclusiveChannel {
                channel: 2,
                fixed_gain: Some(ObjectGain::from_db(12).unwrap())
            })]
        );
    }

    /// 全静音时每个带的 T 都为 0，全部写 50。
    #[test]
    fn silence_writes_zero_everywhere() {
        let mut estimator = DryMatrixEstimator::new(2);
        let silent = || Box::new([0.0; PARAMETER_WINDOW]);
        let rows = estimator.frame(
            &core::array::from_fn(|_| silent()),
            &[silent(), silent()],
            &[None; 2],
        );
        assert_eq!(
            rows,
            vec![[[FINE_DRY_ZERO; PARAMETER_BANDS]; CORE_CHANNELS]; 2]
        );
    }

    /// 只有一路非零的核心是秩亏的正能量情形，λ 使方程组可解：L 列取 1/(1 + λ) 的最近级，其余列为 50。
    #[test]
    fn a_rank_deficient_downmix_is_regularized() {
        let rows = steady(&[(44, pan_5_0(at(0, 0)))], 2);
        let [row] = rows.as_slice() else {
            panic!("一个对象")
        };
        let indices: Vec<u8> = row
            .iter()
            .map(|channel| *channel.get(21).expect("参数带"))
            .collect();
        assert_eq!(indices, [60, 50, 50, 50, 50]);
    }

    #[test]
    fn cholesky_solves_a_symmetric_positive_definite_system() {
        let system: Matrix = [
            [4.0, 1.0, 0.5, 0.0, 0.2],
            [1.0, 3.0, 0.3, 0.1, 0.0],
            [0.5, 0.3, 2.0, 0.4, 0.1],
            [0.0, 0.1, 0.4, 1.5, 0.2],
            [0.2, 0.0, 0.1, 0.2, 1.0],
        ];
        let expected = [0.3, -1.2, 2.5, 0.0, -0.7];
        let target = system.map(|row| row.iter().zip(&expected).map(|(a, x)| a * x).sum());
        for (value, want) in solve_positive_definite(&system, &target)
            .iter()
            .zip(&expected)
        {
            assert!((value - want).abs() < 1e-12);
        }
    }
}
