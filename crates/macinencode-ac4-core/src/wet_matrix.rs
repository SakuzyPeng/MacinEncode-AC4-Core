//! M8-3 的 wet 矩阵估计（ADR-0015 第 4 条）。
//!
//! 解码端按 `TS103190-2:v1.3.1:5.7.3.6` 用去相关输入矩阵 `D = |Wᵀ| C` 把下混 x 混成去相关器输入 `u = |W|ᵀ C x`，
//! 第 de 路经 `TS103190-1:v1.4.1:5.7.7.4` 的全通去相关器得到 y，再按 `z = C x + W y` 重建对象。编码器沿用
//! [`crate::dry_matrix`] 的二阶矩，对每个参数带按迹 `T` 归一化：
//!
//! - 只有与其他对象共用核心声道的对象参与估计。静音对象没有下混输入；可由独占声道单独恢复的对象的 dry 部分已经完整，
//!   它与其他对象之间缺少的二阶矩只是有限窗内的样本相关和量化误差，给它写 wet 只会混入别的对象的去相关信号，
//!   所以这些对象的 wet 行为零。以下各矩阵都只含参与的对象。
//! - 目标为对象之间的二阶矩 `S = R_ss / T`；选定的 dry 行反量化为 C̃，重建的 dry 部分为 `P = C̃ A C̃ᵀ`，
//!   `A = (R_xx + N) / T` 与求 dry 时相同。缺少的部分为 `ΔR = S − P`。
//! - 对 ΔR 做特征分解，按特征值从大到小取至多 K 个有输入的正特征方向，使用其特征值 λ_k 与单位特征向量 v_k。第 k 路去相关器输入的能量为
//!   `|w_k|ᵀ P |w_k|`，wet 列取 `w_k = (λ_k / |v_k|ᵀ P |v_k|)^{1/4} v_k`，使 `w_k` 的输出恰好补上 `λ_k v_k v_kᵀ`。
//!   超出表 32 两端的值取端点，再取最近级。
//! - 整列反号不改变去相关器的输入和补上的二阶矩，但相邻参数带或前后帧的符号不一致会使频率差分与时间差分变长，
//!   相邻 QMF 子带的去相关信号也会在交叠处相消。各列统一取幅度不小于最大分量四分之一的分量中序号最小者为正
//!   （[`SIGN_THRESHOLD`]）。
//! - 去相关器输出之间并不完全无关。按去相关器的冲激响应求两两内积 ρ，各参数带按所含 QMF 子带所在的区域取平均。
//!   量化后的模型误差为 `‖ΔR − Σ_{k,l} ρ_kl (|ŵ_k|ᵀ P |ŵ_l|) ŵ_k ŵ_lᵀ‖_F`。只写前 0 到 K 路的各个候选中取误差最小者，
//!   平局取路数较少者，其余各路为零。
//!
//! 模型忽略瞬态抑制器（`TS103190-1:v1.4.1:5.7.7.4.3`）的衰减，并假定去相关器输出与下混无关。以上估计方法是工程选择，
//! 规范只规定解码端如何使用参数。

use crate::ajoc::{
    AjocQuantization, DECORRELATOR_COEFFICIENTS, DECORRELATOR_REGIONS, FINE_WET_ZERO,
    fine_dry_value, fine_wet_value, nearest_wet_index,
};
#[cfg(test)]
use crate::downmix::CORE_CHANNELS;
use crate::dry_matrix::{CoreNoise, DryRow, FrameMoments, ObjectRoute, PARAMETER_BANDS};
use crate::frame::AjocBands;

/// 编码器所用去相关器的上限（ADR-0015 第 4 条）。规范只有三组去相关器系数，第 4 路起循环复用（`TS103190-2:v1.3.1:5.7.3.5`）。
/// 同一组系数的两路输出之间的相关取决于两路输入之间的相关，按冲激响应求相关系数的模型不再适用，所以编码器至多用三路。
pub(crate) const ENCODER_DECORRELATORS: usize = 3;

/// 一个对象一帧的 wet 参数：每个去相关器、每个参数带一个细量化索引。
pub(crate) type WetRow = crate::frame::AjocWetRow;

/// 第 de 路去相关器所用的系数组：按 0、2、1、0、2、1、0 循环（`TS103190-2:v1.3.1:5.7.3.5`）。
pub(crate) const DECORRELATOR_CYCLE: [usize; crate::frame::AJOC_MAX_DECORRELATORS] =
    [0, 2, 1, 0, 2, 1, 0];

/// 求冲激响应内积所截取的长度。各去相关器的极点都在单位圆内，1024 个时隙后的能量小于 10⁻¹⁵。
const IMPULSE_LENGTH: usize = 1024;

/// 决定列符号的分量门限：幅度不小于最大分量的这一比例的分量中，序号最小者取正。同一组共用声道的对象在相邻参数带和
/// 前后帧的特征向量相近，门限低于各分量的常见比例时取到同一个对象，符号就一致。半窗估计中两个对象的分量比可降到
/// 1/2 以下，所以取 1/4。
const SIGN_THRESHOLD: f64 = 0.25;

/// Jacobi 特征分解的轮数上限。每轮依次消去全部非对角元，二次收敛，十几阶的方阵通常 10 轮以内达到机器精度。
const JACOBI_SWEEPS: usize = 64;

/// wet 估计所用的去相关器模型：编码的去相关器个数与各参数带上去相关器输出两两之间的相关系数。
#[derive(Debug, Clone)]
pub(crate) struct WetModel {
    decorrelators: usize,
    /// 各参数带上第 k、l 路去相关器输出的相关系数，对角为 1。
    correlations: [[[f64; ENCODER_DECORRELATORS]; ENCODER_DECORRELATORS]; PARAMETER_BANDS],
}

impl WetModel {
    /// `decorrelators` 路去相关器、按 `bands` 的参数带划分求相关系数。
    ///
    /// # Panics
    ///
    /// `decorrelators` 不在 1–3。调用方在构造编码器时已核对。
    pub(crate) fn new(decorrelators: usize, bands: AjocBands) -> Self {
        assert!(
            (1..=ENCODER_DECORRELATORS).contains(&decorrelators),
            "编码器用 1–3 路去相关器"
        );
        let regions = region_correlations();
        let mut sums = [[[0.0; ENCODER_DECORRELATORS]; ENCODER_DECORRELATORS]; PARAMETER_BANDS];
        let mut counts = [0_u32; PARAMETER_BANDS];
        for (subband, &band) in bands.subband_bands().iter().enumerate() {
            let region = subband_region(subband);
            let correlations = regions.get(region).expect("三个区域");
            let sum = sums.get_mut(usize::from(band)).expect("参数带");
            for (row, values) in sum.iter_mut().zip(correlations) {
                for (total, value) in row.iter_mut().zip(values) {
                    *total += value;
                }
            }
            let count = counts.get_mut(usize::from(band)).expect("参数带");
            *count = count.checked_add(1).expect("至多 64 个子带");
        }
        let correlations = core::array::from_fn(|band| {
            let count = f64::from(*counts.get(band).expect("参数带"));
            let sum = sums.get(band).expect("参数带");
            core::array::from_fn(|k| {
                core::array::from_fn(|l| {
                    let total = *sum.get(k).and_then(|row| row.get(l)).expect("至多三路");
                    if count > 0.0 {
                        total / count
                    } else {
                        f64::from(u8::from(k == l))
                    }
                })
            })
        });
        Self {
            decorrelators,
            correlations,
        }
    }

    /// 按一个数据点的二阶矩、该点选定的 dry 行、各对象的独占路由和核心量化误差求各对象的 wet 行，取
    /// `quantization` 下的最近级，以细量化索引表示。有独占路由的对象和所写去相关器之外的行为零点 20。
    ///
    /// # Panics
    ///
    /// 估计器未开启对象协方差，或 `dry`、`routes` 的个数与对象数不同。
    pub(crate) fn solve<const N: usize>(
        &self,
        moments: &FrameMoments<N>,
        dry: &[DryRow<N>],
        routes: &[ObjectRoute<N>],
        noise: &CoreNoise<N>,
        quantization: AjocQuantization,
    ) -> Vec<WetRow> {
        let objects = moments.objects();
        assert_eq!(dry.len(), objects, "每个对象一行 dry");
        assert_eq!(routes.len(), objects, "每个对象一路路由说明");
        let mut rows =
            vec![[[FINE_WET_ZERO; PARAMETER_BANDS]; crate::frame::AJOC_MAX_DECORRELATORS]; objects];
        let members: Vec<usize> = routes
            .iter()
            .enumerate()
            .filter_map(|(object, route)| (*route == ObjectRoute::Shared).then_some(object))
            .collect();
        if members.is_empty() {
            return rows;
        }
        for band in 0..PARAMETER_BANDS {
            let Some((trace, shared)) = moments.normalized_downmix(band, noise) else {
                continue;
            };
            let target = moments
                .object_covariance(band)
                .expect("写去相关器时估计器累加对象协方差");
            let dry: Vec<[f64; N]> = members
                .iter()
                .map(|&object| {
                    dry.get(object).expect("对象").map(|values| {
                        fine_dry_value(*values.get(band).expect("参数带"))
                            .expect("表 30 的细量化索引")
                    })
                })
                .collect();
            let correlations = self.correlations.get(band).expect("参数带");
            let columns = self.band_columns(
                &Square::principal(target, objects, &members, trace),
                &dry_power(&dry, &shared),
                correlations,
                quantization,
            );
            for (&object, column) in members.iter().zip(columns) {
                let row = rows.get_mut(object).expect("对象");
                for (values, index) in row.iter_mut().zip(column) {
                    *values.get_mut(band).expect("参数带") = index;
                }
            }
        }
        rows
    }

    /// 一个参数带各对象的 wet 索引：第 o 项依次为各路去相关器的索引。
    fn band_columns(
        &self,
        target: &Square,
        power: &Square,
        correlations: &[[f64; ENCODER_DECORRELATORS]; ENCODER_DECORRELATORS],
        quantization: AjocQuantization,
    ) -> Vec<[u8; ENCODER_DECORRELATORS]> {
        let objects = target.order;
        let mut missing = target.clone();
        missing.subtract(power);
        let mut columns: Vec<Vec<u8>> = Vec::with_capacity(self.decorrelators);
        for (lambda, vector) in missing.eigen() {
            if columns.len() == self.decorrelators || lambda <= 0.0 {
                break;
            }
            let magnitude: Vec<f64> = vector.iter().map(|value| libm::fabs(*value)).collect();
            let feed = power.quadratic(&magnitude, &magnitude);
            let ratio = lambda / feed;
            if feed <= 0.0 || !ratio.is_finite() {
                // 当前方向无法由下混驱动，其后的方向仍可能有能量。
                continue;
            }
            let scale = libm::sqrt(libm::sqrt(ratio));
            columns.push(
                vector
                    .iter()
                    .map(|value| nearest_wet_index(scale * value, quantization))
                    .collect(),
            );
        }
        // 只写前 k 路的各个候选，按量化后的模型误差择优，平局取路数较少者。
        let values: Vec<Vec<f64>> = columns
            .iter()
            .map(|column| {
                column
                    .iter()
                    .map(|&index| fine_wet_value(index).expect("表 32 的细量化索引"))
                    .collect()
            })
            .collect();
        let mut best = 0;
        let mut least = missing.frobenius();
        for used in 1..=values.len() {
            let mut residual = missing.clone();
            let chosen = values.get(..used).expect("至多三路");
            for (k, left) in chosen.iter().enumerate() {
                for (l, right) in chosen.iter().enumerate() {
                    let rho = *correlations
                        .get(k)
                        .and_then(|row| row.get(l))
                        .expect("至多三路");
                    let magnitude = |column: &[f64]| -> Vec<f64> {
                        column.iter().map(|value| libm::fabs(*value)).collect()
                    };
                    let input = power.quadratic(&magnitude(left), &magnitude(right));
                    residual.subtract_outer(rho * input, left, right);
                }
            }
            let error = residual.frobenius();
            if error < least {
                least = error;
                best = used;
            }
        }
        (0..objects)
            .map(|object| {
                core::array::from_fn(|k| {
                    columns
                        .get(..best)
                        .and_then(|chosen| chosen.get(k))
                        .map_or(FINE_WET_ZERO, |column| *column.get(object).expect("对象"))
                })
            })
            .collect()
    }
}

/// dry 部分的二阶矩 `P = C̃ A C̃ᵀ`。
fn dry_power<const N: usize>(dry: &[[f64; N]], shared: &[[f64; N]; N]) -> Square {
    let objects = dry.len();
    let mapped: Vec<[f64; N]> = dry
        .iter()
        .map(|row| {
            core::array::from_fn(|j| {
                row.iter()
                    .zip(shared)
                    .map(|(value, column)| value * column.get(j).expect("五路"))
                    .sum()
            })
        })
        .collect();
    let mut power = Square::zero(objects);
    for (i, left) in mapped.iter().enumerate() {
        for (j, right) in dry.iter().enumerate() {
            power.set(i, j, left.iter().zip(right).map(|(a, b)| a * b).sum());
        }
    }
    power
}

/// 三个子带区域上三路去相关器冲激响应的两两内积，按编码的去相关器序号排列。
fn region_correlations() -> [[[f64; ENCODER_DECORRELATORS]; ENCODER_DECORRELATORS]; 3] {
    core::array::from_fn(|region| {
        let responses: [[f64; IMPULSE_LENGTH]; ENCODER_DECORRELATORS] =
            core::array::from_fn(|de| {
                impulse_response(region, *DECORRELATOR_CYCLE.get(de).expect("至多七路"))
            });
        core::array::from_fn(|k| {
            core::array::from_fn(|l| {
                let left = responses.get(k).expect("至多三路");
                let right = responses.get(l).expect("至多三路");
                left.iter().zip(right).map(|(a, b)| a * b).sum()
            })
        })
    })
}

/// 第 `subband` 个 QMF 子带所在的去相关器区域（`TS103190-1:v1.4.1:5.7.7.4.1` 表 198）。
pub(crate) fn subband_region(subband: usize) -> usize {
    DECORRELATOR_REGIONS
        .iter()
        .rposition(|&(first, _, _)| usize::from(first) <= subband)
        .expect("区域 k0 从子带 0 起")
}

/// 区域 `region` 中去相关器 `filter` 的全通部分对单位冲激的响应，不含各路相同的延迟（`TS103190-1:v1.4.1:5.7.7.4.2`
/// 伪代码 111）。
fn impulse_response(region: usize, filter: usize) -> [f64; IMPULSE_LENGTH] {
    let &(_, _, length) = DECORRELATOR_REGIONS.get(region).expect("三个区域");
    let length = usize::from(length);
    let a = DECORRELATOR_COEFFICIENTS
        .get(region)
        .and_then(|filters| filters.get(filter))
        .expect("三个区域、三组系数");
    let coefficient = |i: usize| *a.get(i).expect("至多 8 个系数");
    let a0 = coefficient(0);
    let mut y = [0.0; IMPULSE_LENGTH];
    for t in 0..IMPULSE_LENGTH {
        // b[i] = a[length − i]；输入只在 t = 0 为 1。
        let mut value = if t == 0 {
            coefficient(length) / a0
        } else {
            0.0
        };
        for i in 1..=length {
            let input = if t == i {
                coefficient(length.checked_sub(i).expect("i 不超过长度"))
            } else {
                0.0
            };
            let feedback = t
                .checked_sub(i)
                .map_or(0.0, |past| *y.get(past).expect("已算的时隙"));
            value += (input - coefficient(i) * feedback) / a0;
        }
        *y.get_mut(t).expect("时隙") = value;
    }
    y
}

/// 按行存放的实对称方阵。
#[derive(Debug, Clone)]
struct Square {
    order: usize,
    values: Vec<f64>,
}

impl Square {
    fn zero(order: usize) -> Self {
        Self {
            order,
            values: vec![0.0; order.checked_mul(order).expect("对象数很小")],
        }
    }

    /// 按行存放的 `order` 阶方阵 `values` 中 `members` 所列行列组成的主子阵，除以 `scale`。
    fn principal(values: &[f64], order: usize, members: &[usize], scale: f64) -> Self {
        assert_eq!(
            values.len(),
            order.checked_mul(order).expect("对象数很小"),
            "方阵"
        );
        let full = Self {
            order,
            values: values.to_vec(),
        };
        let mut part = Self::zero(members.len());
        for (i, &row) in members.iter().enumerate() {
            for (j, &column) in members.iter().enumerate() {
                part.set(i, j, full.get(row, column) / scale);
            }
        }
        part
    }

    /// 按行存放的 `order` 阶方阵 `values` 除以 `scale`。
    #[cfg(test)]
    fn scaled(values: &[f64], order: usize, scale: f64) -> Self {
        assert_eq!(
            values.len(),
            order.checked_mul(order).expect("对象数很小"),
            "方阵"
        );
        Self {
            order,
            values: values.iter().map(|value| value / scale).collect(),
        }
    }

    fn index(&self, row: usize, column: usize) -> usize {
        row.checked_mul(self.order)
            .and_then(|start| start.checked_add(column))
            .expect("下标在方阵内")
    }

    fn get(&self, row: usize, column: usize) -> f64 {
        *self
            .values
            .get(self.index(row, column))
            .expect("下标在方阵内")
    }

    fn set(&mut self, row: usize, column: usize, value: f64) {
        let index = self.index(row, column);
        *self.values.get_mut(index).expect("下标在方阵内") = value;
    }

    fn subtract(&mut self, other: &Self) {
        for (value, other) in self.values.iter_mut().zip(&other.values) {
            *value -= other;
        }
    }

    /// 减去 `scale · left rightᵀ`。
    fn subtract_outer(&mut self, scale: f64, left: &[f64], right: &[f64]) {
        for (i, a) in left.iter().enumerate() {
            for (j, b) in right.iter().enumerate() {
                let value = self.get(i, j) - scale * a * b;
                self.set(i, j, value);
            }
        }
    }

    /// `leftᵀ M right`。
    fn quadratic(&self, left: &[f64], right: &[f64]) -> f64 {
        left.iter()
            .enumerate()
            .map(|(i, a)| {
                a * right
                    .iter()
                    .enumerate()
                    .map(|(j, b)| self.get(i, j) * b)
                    .sum::<f64>()
            })
            .sum()
    }

    fn frobenius(&self) -> f64 {
        libm::sqrt(self.values.iter().map(|value| value * value).sum())
    }

    /// 循环 Jacobi 法的特征分解：按特征值从大到小给出 (λ, v)，v 为单位向量，幅度不小于最大分量的
    /// [`SIGN_THRESHOLD`] 倍的分量中序号最小者为正。特征值相同时按 Jacobi 旋转后的对角顺序。
    fn eigen(&self) -> Vec<(f64, Vec<f64>)> {
        let order = self.order;
        let mut a = self.clone();
        let mut vectors = Self::zero(order);
        for i in 0..order {
            vectors.set(i, i, 1.0);
        }
        let scale = a.frobenius();
        for _ in 0..JACOBI_SWEEPS {
            let off: f64 = (0..order)
                .flat_map(|p| (0..order).filter(move |&q| q != p).map(move |q| (p, q)))
                .map(|(p, q)| a.get(p, q) * a.get(p, q))
                .sum();
            if off <= f64::EPSILON * f64::EPSILON * scale * scale {
                break;
            }
            for p in 0..order {
                for q in p.saturating_add(1)..order {
                    let apq = a.get(p, q);
                    if apq == 0.0 {
                        continue;
                    }
                    // 旋转角使 a'_pq = 0：θ = (a_qq − a_pp) / (2 a_pq)，t = sgn(θ) / (|θ| + √(θ² + 1))。
                    let theta = (a.get(q, q) - a.get(p, p)) / (2.0 * apq);
                    let t = libm::copysign(1.0, theta)
                        / (libm::fabs(theta) + libm::sqrt(theta * theta + 1.0));
                    let c = 1.0 / libm::sqrt(t * t + 1.0);
                    let s = t * c;
                    for k in 0..order {
                        let (kp, kq) = (a.get(k, p), a.get(k, q));
                        a.set(k, p, c * kp - s * kq);
                        a.set(k, q, s * kp + c * kq);
                    }
                    for k in 0..order {
                        let (pk, qk) = (a.get(p, k), a.get(q, k));
                        a.set(p, k, c * pk - s * qk);
                        a.set(q, k, s * pk + c * qk);
                    }
                    for k in 0..order {
                        let (kp, kq) = (vectors.get(k, p), vectors.get(k, q));
                        vectors.set(k, p, c * kp - s * kq);
                        vectors.set(k, q, s * kp + c * kq);
                    }
                }
            }
        }
        let mut pairs: Vec<(f64, Vec<f64>)> = (0..order)
            .map(|j| {
                let mut vector: Vec<f64> = (0..order).map(|i| vectors.get(i, j)).collect();
                let largest = vector
                    .iter()
                    .fold(0.0, |largest: f64, value| largest.max(libm::fabs(*value)));
                let leading = vector
                    .iter()
                    .position(|value| libm::fabs(*value) >= SIGN_THRESHOLD * largest)
                    .expect("单位向量有非零分量");
                if vector.get(leading).is_some_and(|&value| value < 0.0) {
                    for value in &mut vector {
                        *value = -*value;
                    }
                }
                (a.get(j, j), vector)
            })
            .collect();
        // 稳定排序：特征值相同时保持对角顺序。
        pairs.sort_by(|left, right| right.0.total_cmp(&left.0));
        pairs
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::qmf::QMF_SUBBANDS;

    /// 冲激响应内积与测试外的 Python 计算相同（按规范表 199–201 的系数另行录入，截取 1024 个时隙）。各去相关器都是
    /// 全通的，能量为 1；k2 区域的 D0 与 D1 相关系数达 0.54。
    #[test]
    fn decorrelator_impulse_responses_are_all_pass_with_known_cross_products() {
        for region in 0..3 {
            for filter in 0..3 {
                let response = impulse_response(region, filter);
                let energy: f64 = response.iter().map(|value| value * value).sum();
                assert!((energy - 1.0).abs() < 1e-12, "{region} {filter} {energy}");
            }
        }
        // 区域 k0、k1、k2 上 D0·D1、D0·D2、D1·D2 的内积。
        let expected = [
            [
                0.004_779_973_200_773,
                -0.064_016_673_587_245,
                0.184_363_773_188_359,
            ],
            [
                0.178_737_661_557_388,
                0.197_213_687_556_248,
                0.105_786_482_387_220,
            ],
            [
                0.536_855_552_044_197,
                0.130_682_001_958_211,
                0.211_272_464_407_866,
            ],
        ];
        let correlations = region_correlations();
        for (region, [d0_d1, d0_d2, d1_d2]) in expected.into_iter().enumerate() {
            let matrix = correlations.get(region).expect("三个区域");
            let at = |k: usize, l: usize| *matrix.get(k).and_then(|row| row.get(l)).expect("三路");
            // 编码的第 0、1、2 路依次用 D0、D2、D1。
            for (k, l, value) in [(0, 2, d0_d1), (0, 1, d0_d2), (1, 2, d1_d2)] {
                assert!((at(k, l) - value).abs() < 1e-12, "{region} {k} {l}");
                assert_eq!(at(k, l), at(l, k));
            }
            for k in 0..3 {
                assert!((at(k, k) - 1.0).abs() < 1e-12);
            }
        }
    }

    /// 参数带的相关系数是所含子带所在区域的平均：23 带的首带（子带 0）、第 7 带（子带 7）和末带（子带 48–63）各在
    /// 一个区域内，7 带的第 3 带（子带 4–7，表 28）跨 k0、k1 两个区域，按子带数加权。
    #[test]
    fn band_correlations_average_the_regions_of_their_subbands() {
        let regions = region_correlations();
        let at = |matrix: &[[f64; 3]; 3], k: usize, l: usize| {
            *matrix.get(k).and_then(|row| row.get(l)).expect("三路")
        };
        let full = WetModel::new(3, AjocBands::FULL);
        let region = |r: usize| regions.get(r).expect("三个区域");
        let band = |model: &WetModel, b: usize| *model.correlations.get(b).expect("参数带");
        // 同一区域的子带求平均只有舍入误差。
        for (b, r) in [(0, 0), (7, 1), (22, 2)] {
            assert!((at(&band(&full, b), 0, 2) - at(region(r), 0, 2)).abs() < 1e-15);
        }
        let seven = AjocBands::new(7).expect("表 78 的带数");
        let subbands = seven.subband_bands();
        let members: Vec<usize> = (0..QMF_SUBBANDS)
            .filter(|&sb| subbands.get(sb) == Some(&3))
            .collect();
        assert_eq!(members, [4, 5, 6, 7], "表 28 七带的第 3 带");
        let mixed = WetModel::new(3, seven);
        let expected = (3.0 * at(region(0), 0, 2) + at(region(1), 0, 2)) / 4.0;
        assert!((at(&band(&mixed, 3), 0, 2) - expected).abs() < 1e-15);
    }

    /// Jacobi 分解还原对称矩阵：`Σ λ v vᵀ` 与原矩阵相同，特征向量两两正交，特征值从大到小，幅度不小于最大分量四分之一
    /// 的分量中序号最小者为正。
    #[test]
    fn jacobi_eigen_reconstructs_a_symmetric_matrix() {
        let values = [
            4.0, 1.0, -2.0, 0.5, //
            1.0, 3.0, 0.0, -1.0, //
            -2.0, 0.0, -1.0, 0.25, //
            0.5, -1.0, 0.25, 2.0,
        ];
        let matrix = Square::scaled(&values, 4, 1.0);
        let pairs = matrix.eigen();
        assert!(pairs.windows(2).all(|pair| match pair {
            [left, right] => left.0 >= right.0,
            _ => unreachable!("windows(2)"),
        }));
        let mut rebuilt = Square::zero(4);
        for (lambda, vector) in &pairs {
            rebuilt.subtract_outer(-lambda, vector, vector);
            let norm: f64 = vector.iter().map(|value| value * value).sum();
            assert!((norm - 1.0).abs() < 1e-12);
            let largest = vector.iter().fold(0.0, |m: f64, value| m.max(value.abs()));
            let leading = vector
                .iter()
                .find(|value| value.abs() >= SIGN_THRESHOLD * largest)
                .expect("非零向量");
            assert!(*leading > 0.0, "{vector:?}");
        }
        rebuilt.subtract(&matrix);
        assert!(rebuilt.frobenius() < 1e-12);
        for (i, (_, left)) in pairs.iter().enumerate() {
            for (_, right) in pairs.iter().skip(i.saturating_add(1)) {
                let dot: f64 = left.iter().zip(right).map(|(a, b)| a * b).sum();
                assert!(dot.abs() < 1e-12);
            }
        }
        // 对角阵不旋转：特征值即对角元，并列时保持原顺序。
        let diagonal = Square::scaled(&[1.0, 0.0, 0.0, 0.0, 2.0, 0.0, 0.0, 0.0, 2.0], 3, 1.0);
        let pairs = diagonal.eigen();
        let order: Vec<Vec<f64>> = pairs.into_iter().map(|(_, vector)| vector).collect();
        assert_eq!(
            order,
            [
                vec![0.0, 1.0, 0.0],
                vec![0.0, 0.0, 1.0],
                vec![1.0, 0.0, 0.0]
            ]
        );
    }

    fn model(decorrelators: usize) -> WetModel {
        WetModel::new(decorrelators, AjocBands::FULL)
    }

    /// 去相关器输出两两无关，用来单独核对缩放与择优。
    const INDEPENDENT: [[f64; 3]; 3] = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];

    /// 同处一个声道的两个等能量无关对象：dry 各取 0.5，缺少的部分是秩 1 的 `[[1, −1], [−1, 1]] / 4`。一路去相关器
    /// 按 (λ / vᵀPv)^{1/4} = 1 / √2 缩放特征向量，两行 wet 符号相反，补足各自的能量并消去 dry 部分的相关。
    #[test]
    fn a_shared_pair_gets_opposite_wet_rows() {
        let target = Square::scaled(&[0.5, 0.0, 0.0, 0.5], 2, 1.0);
        let mut power = Square::zero(2);
        for i in 0..2 {
            for j in 0..2 {
                power.set(i, j, 0.25);
            }
        }
        let columns = model(1).band_columns(&target, &power, &INDEPENDENT, AjocQuantization::Fine);
        // 1/√2 ≈ 0.7071 的最近级是 (27 − 20) × 205/2048 = 0.7007。
        assert_eq!(columns, [[27, 20, 20], [13, 20, 20]]);
        // 多给的两路没有正特征值可用。
        let columns = model(3).band_columns(&target, &power, &INDEPENDENT, AjocQuantization::Fine);
        assert_eq!(columns, [[27, 20, 20], [13, 20, 20]]);
        // 粗量化取偶数级：0.7007 恰在 0.6006 与 0.8008 的中点附近，取最近者 0.6006（索引 26）或 0.8008（索引 28）。
        let coarse = model(1).band_columns(&target, &power, &INDEPENDENT, AjocQuantization::Coarse);
        let expected = nearest_wet_index(libm::sqrt(0.5), AjocQuantization::Coarse);
        assert_eq!(coarse.first().map(|column| column[0]), Some(expected));
    }

    /// 单个对象的 dry 部分只重建四分之一能量，缺少 0.75。去相关器输入的能量为 w²·0.25，输出再乘 w，所以
    /// w⁴·0.25 = 0.75，w = 3^{1/4} ≈ 1.316，最近级为 (33 − 20) × 205/2048 ≈ 1.301。
    #[test]
    fn a_lone_object_restores_the_missing_energy_through_the_fourth_root() {
        let target = Square::scaled(&[1.0], 1, 1.0);
        let power = Square::scaled(&[0.25], 1, 1.0);
        let columns = model(3).band_columns(&target, &power, &INDEPENDENT, AjocQuantization::Fine);
        assert_eq!(columns, [[33, 20, 20]]);
    }

    /// dry 已能完整重建时没有缺少的部分，wet 全为零；缺少的部分为负（dry 能量过多）时去相关器也无法补偿。
    #[test]
    fn complete_or_excessive_dry_parts_need_no_wet() {
        let target = Square::scaled(&[1.0, 0.2, 0.2, 0.5], 2, 1.0);
        let columns = model(3).band_columns(&target, &target, &INDEPENDENT, AjocQuantization::Fine);
        assert_eq!(columns, [[20; 3]; 2]);
        let mut excessive = target.clone();
        excessive.subtract_outer(-0.5, &[1.0, 0.0], &[1.0, 0.0]);
        let columns =
            model(3).band_columns(&target, &excessive, &INDEPENDENT, AjocQuantization::Fine);
        assert_eq!(columns, [[20; 3]; 2]);
    }

    /// dry 部分没有能量时去相关器没有输入，即使缺少的部分很大也不写 wet。
    #[test]
    fn a_silent_dry_part_feeds_no_decorrelator() {
        let target = Square::scaled(&[1.0, 0.0, 0.0, 1.0], 2, 1.0);
        let columns = model(2).band_columns(
            &target,
            &Square::zero(2),
            &INDEPENDENT,
            AjocQuantization::Fine,
        );
        assert_eq!(columns, [[20; 3]; 2]);
    }

    /// 第一对反相对象在下混中相消。第二对对象共享另一声道，仍可占用第一路去相关器。
    #[test]
    fn an_unfed_direction_leaves_the_decorrelator_for_the_next_pair() {
        let mut target = Square::zero(4);
        for (i, j, power) in [
            (0, 0, 4.0),
            (0, 1, -4.0),
            (1, 0, -4.0),
            (1, 1, 4.0),
            (2, 2, 0.5),
            (3, 3, 0.5),
        ] {
            target.set(i, j, power);
        }
        let mut dry = Square::zero(4);
        for i in 2..4 {
            for j in 2..4 {
                dry.set(i, j, 0.25);
            }
        }
        for count in [1, 2] {
            let columns =
                model(count).band_columns(&target, &dry, &INDEPENDENT, AjocQuantization::Fine);
            assert_eq!(columns, [[20; 3], [20; 3], [27, 20, 20], [13, 20, 20]]);
        }
    }

    /// 经 QMF 二阶矩的整条路径：两个无关的白噪声对象都在中置声道，第三个独占左前。dry 给共用中置的两个对象各取约
    /// 0.5，一路去相关器在每个参数带给它们写对象 0 为正、对象 1 为负、幅度接近 1/√2 的 wet，第 1 路起为零。独占的对象
    /// 不参与估计，wet 全为零；若让它参与，有限窗内的样本相关会给它分到非零的 wet。开启对象协方差不改变 dry 的解，
    /// 两段的协方差之和等于整窗。
    #[test]
    fn a_shared_noise_pair_gets_opposite_wet_rows_in_every_band() {
        use crate::dry_matrix::{DryMatrixEstimator, PARAMETER_WINDOW};
        let mut sources = [
            crate::test_noise::Gaussian::new(1),
            crate::test_noise::Gaussian::new(2),
            crate::test_noise::Gaussian::new(3),
        ];
        let mut plain = DryMatrixEstimator::new(3, AjocBands::FULL);
        let mut tracked = DryMatrixEstimator::new(3, AjocBands::FULL).with_object_covariance();
        let mut split = DryMatrixEstimator::new(3, AjocBands::FULL).with_object_covariance();
        let model = WetModel::new(1, AjocBands::FULL);
        let noise: CoreNoise = [[[0.0; CORE_CHANNELS]; CORE_CHANNELS]; PARAMETER_BANDS];
        let routes = [
            ObjectRoute::Shared,
            ObjectRoute::Shared,
            ObjectRoute::Anchor {
                channel: 0,
                fixed_gain: Some(crate::oamd::ObjectGain::UNITY),
            },
        ];
        let fine = AjocQuantization::Fine;
        let mut leaked = 0;
        for frame in 0..3 {
            let essences: Vec<Box<[f64; PARAMETER_WINDOW]>> = sources
                .iter_mut()
                .map(|source| Box::new(core::array::from_fn(|_| 0.1 * source.next())))
                .collect();
            let sample = |object: usize, n: usize| {
                *essences
                    .get(object)
                    .and_then(|essence| essence.get(n))
                    .expect("对象和采样")
            };
            let downmix: [Box<[f64; PARAMETER_WINDOW]>; CORE_CHANNELS] =
                core::array::from_fn(|channel| {
                    Box::new(core::array::from_fn(|n| match channel {
                        0 => sample(2, n),
                        2 => sample(0, n) + sample(1, n),
                        _ => 0.0,
                    }))
                });
            let [reference] =
                <[FrameMoments; 1]>::try_from(plain.analyze(&downmix, &essences, None))
                    .expect("整窗一段");
            let [moments] =
                <[FrameMoments; 1]>::try_from(tracked.analyze(&downmix, &essences, None))
                    .expect("整窗一段");
            let halves = split.analyze(&downmix, &essences, Some(16));
            let dry = moments.solve(&routes, &noise, fine);
            assert_eq!(dry, reference.solve(&routes, &noise, fine));
            assert!(reference.object_covariance(0).is_none());
            for band in 0..PARAMETER_BANDS {
                let whole = moments.object_covariance(band).expect("已累加");
                let parts: Vec<&[f64]> = halves
                    .iter()
                    .map(|half| half.object_covariance(band).expect("已累加"))
                    .collect();
                for (index, value) in whole.iter().enumerate() {
                    let sum: f64 = parts
                        .iter()
                        .map(|part| part.get(index).expect("同阶"))
                        .sum();
                    assert!(
                        (value - sum).abs() <= 1e-12 * value.abs().max(1e-30),
                        "{band} {index}"
                    );
                }
                for i in 0..3_usize {
                    for j in 0..3_usize {
                        assert_eq!(whole.get(i * 3 + j), whole.get(j * 3 + i), "对称");
                    }
                }
            }
            if frame == 0 {
                // 首帧的 QMF 历史是补零。
                continue;
            }
            let wet = model.solve(&moments, &dry, &routes, &noise, fine);
            let silent = [[FINE_WET_ZERO; PARAMETER_BANDS]; crate::frame::AJOC_MAX_DECORRELATORS];
            assert_eq!(wet.get(2), Some(&silent), "独占左前的对象");
            for band in 0..PARAMETER_BANDS {
                let index = |object: usize, decorrelator: usize| {
                    *wet.get(object)
                        .and_then(|row| row.get(decorrelator))
                        .and_then(|values| values.get(band))
                        .expect("对象、去相关器和参数带")
                };
                // 低频参数带只含一个 QMF 子带的 32 个时隙，两路噪声的样本相关可达 0.4，幅度因此偏离 1/√2。
                let (first, second) = (i32::from(index(0, 0)), i32::from(index(1, 0)));
                assert!((3..=9).contains(&(first - 20)), "{frame} {band}: {first}");
                assert!((3..=9).contains(&(20 - second)), "{frame} {band}: {second}");
                for object in 0..2 {
                    for decorrelator in 1..crate::frame::AJOC_MAX_DECORRELATORS {
                        assert_eq!(index(object, decorrelator), FINE_WET_ZERO);
                    }
                }
            }
            let joined = model.solve(&moments, &dry, &[ObjectRoute::Shared; 3], &noise, fine);
            if joined.get(2) != Some(&silent) {
                leaked += 1;
            }
        }
        assert_eq!(leaked, 2, "两帧有信号的帧");
    }

    /// 两路去相关器输出完全相关时，第二路只会让模型误差变大：择优只留第一路。输出无关时两路都写。
    #[test]
    fn correlated_decorrelators_are_dropped_when_they_add_error() {
        // 三个无关对象混在同一路，dry 各取 1/3；缺少的部分有两个相等的正特征值。
        let target = Square::scaled(
            &[
                1.0 / 3.0,
                0.0,
                0.0,
                0.0,
                1.0 / 3.0,
                0.0,
                0.0,
                0.0,
                1.0 / 3.0,
            ],
            3,
            1.0,
        );
        let mut power = Square::zero(3);
        for i in 0..3 {
            for j in 0..3 {
                power.set(i, j, 1.0 / 9.0);
            }
        }
        let two = model(2);
        let columns = two.band_columns(&target, &power, &INDEPENDENT, AjocQuantization::Fine);
        let used = |columns: &[[u8; 3]]| {
            (0..3)
                .filter(|&k| {
                    columns
                        .iter()
                        .any(|column| column.get(k).is_some_and(|&index| index != FINE_WET_ZERO))
                })
                .count()
        };
        assert_eq!(used(&columns), 2);
        let correlated = [[1.0; 3]; 3];
        let columns = two.band_columns(&target, &power, &correlated, AjocQuantization::Fine);
        assert_eq!(used(&columns), 1);
    }
}
