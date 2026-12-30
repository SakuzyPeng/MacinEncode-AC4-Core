//! A-JOC 的 dry 矩阵估计（ADR-0008 第 6 条）。
//!
//! 对未编码的核心下混 x 和增益前的对象本体 s 连续做 QMF 分析。第 k 帧参数的 32 个时隙依次送入输入采样
//! `[k × 2048 − 736, (k + 1) × 2048 − 736)`，由调用方截取。每个参数带（表 28 中所选带数的一列，缺省为 23 带，
//! ADR-0012 第 2 条）在全部时隙和子带上累加
//! `R_xx = Σ Re(x xᴴ)`、`R_sx = Σ Re(s xᴴ)`、`R_ss = Σ |s|²`，令 `T = tr(R_xx)`：
//!
//! - 下混或对象在该带没有能量时，写零行。
//! - 路由完全分离时，只用对象实际占用的列。单列对象沿用单列解，多列对象用子矩阵自身的迹归一化。
//! - 共享多列时，用同帧 ASF 重建谱相对原谱的误差互相关，估计量化误差在各 QMF 列中的二阶矩 `N`。
//!   求解和候选择优都使用 `A = (R_xx + N) / T`。估计保留各声道误差的相关性，包含相减时的误差功率。
//! - 令 `E = ‖R_sx‖² / R_ss`，按 `λ` 和 `λ × max(E / T, 10⁻¹⁰)` 分别正则化，`λ = 0.001`。
//!   解取表 30 的最近级，粗量化时取表 29 的最近级（ADR-0013 第 2 条），等距取较小索引。两组量化索引和零行以模型中的
//!   重建误差择优，平局取靠前者。
//!
//! 每帧两个数据点时（ADR-0014 第 4 条），以调用方给出的时隙为界把 32 个时隙分成两段，各段分别累加二阶矩、按该段
//! 新送入的采样判定路由并求解；核心量化误差仍按整帧估计。
//!
//! 写去相关器时（ADR-0015 第 4 条），估计器另累加对象之间的二阶矩 `Σ Re(s sᴴ)`，供 `wet_matrix` 估计 wet 矩阵。
//!
//! 开启时间平滑时（ADR-0017 第 2、3 条），[`MomentSmoother`] 按 `M̄ = β M̄' + (1 − β) M` 逐带递归平均各段的二阶矩，
//! 元数据改变时整体重置，能量相差超过 4 倍的参数带单独重置，再按平滑后的二阶矩求解。
//!
//! 矩阵的列按全带核心布局排列（ADR-0020）。以上估计方法是工程选择，规范只规定解码端如何使用参数。

use crate::ajoc::{
    AJOC_NUM_BANDS, AjocQuantization, FINE_DRY_ZERO, fine_dry_value, nearest_dry_index,
};
use crate::downmix::{CORE_CHANNELS, pan};
use crate::frame::AjocBands;
use crate::mdct::{Complex, LONG_BLOCK_LINES};
use crate::oamd::ObjectGain;
use crate::qmf::{HISTORY, QMF_SUBBANDS, QmfAnalysis};
use crate::scene::ObjectSchedule;

/// 二阶矩与 dry 行按表 78 的最大带数留出存储（`ajoc_num_bands_code = 0`）。所选带数较少时只用前几项，
/// 其余参数带没有能量，求解后保持零行。
pub(crate) const PARAMETER_BANDS: usize = crate::frame::AJOC_PARAMETER_BANDS;

/// 每帧参数所用的新采样数，即 32 个 QMF 时隙（表 189）。
pub(crate) const PARAMETER_WINDOW: usize = 2048;

/// 按迹归一化后的正则化参数 λ（ADR-0008 第 6 条的工程参数）。
pub(crate) const REGULARIZATION: f64 = 0.001;

/// 相干能量比例的数值下限，使正则项至少为 10⁻¹³。
const COHERENT_ENERGY_FLOOR: f64 = 1e-10;

const _: () = assert!(PARAMETER_WINDOW.is_multiple_of(QMF_SUBBANDS));

/// 一个对象一帧的 dry 参数：每路核心声道、每个参数带一个细量化索引。
pub(crate) type DryRow<const N: usize = CORE_CHANNELS> = crate::frame::AjocDryRow<N>;

type Matrix<const N: usize = CORE_CHANNELS> = [[f64; N]; N];
type Vector<const N: usize = CORE_CHANNELS> = [f64; N];

/// 各参数带的核心量化误差矩阵。两轴分别按对应声道的原始 MDCT 均方根归一化。
pub(crate) type CoreNoise<const N: usize = CORE_CHANNELS> = [Matrix<N>; PARAMETER_BANDS];

/// 对本帧各路原谱和实际 ASF 重建谱计算误差的互相关。相关的误差也会随核心声道相加或相消。谱线按 QMF 子带
/// 归入 `bands` 的参数带，与 [`DryMatrixEstimator`] 的划分相同。
pub(crate) fn relative_core_noise<const N: usize>(
    spectra: &[([f64; LONG_BLOCK_LINES], [f64; LONG_BLOCK_LINES])],
    bands: AjocBands,
) -> CoreNoise<N> {
    const { assert!(LONG_BLOCK_LINES.is_multiple_of(QMF_SUBBANDS)) };
    assert_eq!(spectra.len(), N, "每个核心声道对应一组原谱和重建谱");
    let width = LONG_BLOCK_LINES / QMF_SUBBANDS;
    let bands = bands.subband_bands();
    let mut powers = [[0.0; N]; PARAMETER_BANDS];
    let mut noise = [[[0.0; N]; N]; PARAMETER_BANDS];
    for (k, band) in bands
        .into_iter()
        .flat_map(|band| core::iter::repeat_n(band, width))
        .enumerate()
    {
        let energy = powers.get_mut(usize::from(band)).expect("参数带");
        let covariance = noise.get_mut(usize::from(band)).expect("参数带");
        let mut residual = [0.0; N];
        for (((original, decoded), power), delta) in spectra.iter().zip(energy).zip(&mut residual) {
            let x = *original.get(k).expect("长块谱线");
            *power += x * x;
            *delta = decoded.get(k).expect("长块谱线") - x;
        }
        for (row, di) in covariance.iter_mut().zip(residual) {
            for (entry, dj) in row.iter_mut().zip(residual) {
                *entry += di * dj;
            }
        }
    }
    for (covariance, energy) in noise.iter_mut().zip(powers) {
        let norm = energy.map(libm::sqrt);
        for (row, left) in covariance.iter_mut().zip(norm) {
            for (entry, right) in row.iter_mut().zip(norm) {
                let scale = left * right;
                *entry = if scale > 0.0 { *entry / scale } else { 0.0 };
            }
        }
    }
    noise
}

/// 参数窗及 QMF 历史中，对象参与核心下混的方式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ObjectRoute<const N: usize = CORE_CHANNELS> {
    /// 整段增益为静音，或未路由到任何核心声道。
    NotInDownmix,
    /// 至少一个使用的核心声道还接收其他对象。
    Shared,
    Anchor {
        channel: usize,
        fixed_gain: Option<ObjectGain>,
    },
    Panned([bool; N]),
}

/// 计算每个对象在从 `window_start` 起 `window_len` 个采样的参数窗中的下混路由。位置跳变前的 QMF 历史
/// 也参与判定。每帧两个数据点时，各数据点按自己的半窗判定（ADR-0014 第 4 条）。
pub(crate) fn routed_objects<const N: usize>(
    schedule: &ObjectSchedule,
    window_start: i64,
    window_len: usize,
    input_samples: u64,
    extend: impl Fn(usize, i64, i64, &mut [bool; N]),
) -> Vec<ObjectRoute<N>> {
    // 首尾补零没有声道路由。整个窗只含补零时所有带的能量为零。
    let last_input = i64::try_from(input_samples.saturating_sub(1)).unwrap_or(i64::MAX);
    let first = window_start
        .saturating_sub(HISTORY as i64)
        .clamp(0, last_input);
    let span = i64::try_from(window_len.saturating_sub(1)).expect("参数窗不超过一帧");
    let last = window_start.saturating_add(span).clamp(0, last_input);
    let mut contributors = [0_usize; N];
    let candidates: Vec<_> = schedule
        .window_properties(first, last)
        .enumerate()
        .map(|(object, (positions, gain))| {
            if gain == Some(ObjectGain::SILENT) {
                return None;
            }
            let mut used = [false; N];
            for position in positions {
                for (active, pan) in used.iter_mut().zip(pan::<N>(position)) {
                    *active |= pan != 0.0;
                }
            }
            extend(object, first, last, &mut used);
            for (count, active) in contributors.iter_mut().zip(used) {
                if active {
                    *count = count.saturating_add(1);
                }
            }
            Some((used, gain))
        })
        .collect();
    candidates
        .into_iter()
        .map(|candidate| {
            let Some((used, fixed_gain)) = candidate else {
                return ObjectRoute::NotInDownmix;
            };
            if used
                .iter()
                .zip(contributors)
                .any(|(&active, count)| active && count > 1)
            {
                return ObjectRoute::Shared;
            }
            let mut active = used.iter().enumerate().filter(|&(_, &used)| used);
            let Some((channel, _)) = active.next() else {
                return ObjectRoute::NotInDownmix;
            };
            if active.next().is_some() {
                ObjectRoute::Panned(used)
            } else {
                ObjectRoute::Anchor {
                    channel,
                    fixed_gain,
                }
            }
        })
        .collect()
}

#[cfg(test)]
pub(crate) fn object_routes<const N: usize>(
    schedule: &ObjectSchedule,
    window_start: i64,
    window_len: usize,
    input_samples: u64,
) -> Vec<ObjectRoute<N>> {
    routed_objects(
        schedule,
        window_start,
        window_len,
        input_samples,
        |_, _, _, _| {},
    )
}

/// 闭区间 `[first, last]` 内各对象的位置和增益都不变：没有改变位置的更新，也没有增益更新或渐变（ADR-0017 第 3 条）。
/// 区间与 [`routed_objects`] 一样截到输入采样内，首尾补零不影响判定。
pub(crate) fn metadata_steady(
    schedule: &ObjectSchedule,
    first: i64,
    last: i64,
    input_samples: u64,
) -> bool {
    let last_input = i64::try_from(input_samples.saturating_sub(1)).unwrap_or(i64::MAX);
    schedule
        .window_properties(first.clamp(0, last_input), last.clamp(0, last_input))
        .all(|(mut positions, gain)| {
            let start = positions.next();
            gain.is_some() && positions.all(|position| Some(position) == start)
        })
}

/// 跨帧保留 QMF 状态的估计器。由零状态开始，等价于在首帧参数窗之前补零。
#[derive(Debug, Clone)]
pub(crate) struct DryMatrixEstimator<const N: usize = CORE_CHANNELS> {
    downmix: Vec<QmfAnalysis>,
    objects: Vec<QmfAnalysis>,
    /// 各 QMF 子带所属的参数带。
    bands: [u8; QMF_SUBBANDS],
    /// 是否累加对象之间的二阶矩（[`Self::with_object_covariance`]）。
    covariance: bool,
}

impl<const N: usize> DryMatrixEstimator<N> {
    /// `bands` 决定二阶矩按表 28 的哪一列累加，也就是所求 dry 参数的带数。
    pub(crate) fn new(objects: usize, bands: AjocBands) -> Self {
        const {
            assert!(AJOC_NUM_BANDS[0] == PARAMETER_BANDS);
        }
        Self {
            downmix: vec![QmfAnalysis::new(); N],
            objects: vec![QmfAnalysis::new(); objects],
            bands: bands.subband_bands(),
            covariance: false,
        }
    }

    /// 另累加对象之间的二阶矩，供 wet 矩阵估计使用（ADR-0015 第 4 条）。dry 所用的二阶矩不变。
    pub(crate) fn with_object_covariance(mut self) -> Self {
        self.covariance = true;
        self
    }

    /// 送入一帧参数窗并求 dry 索引，等于整窗的 [`Self::analyze`] 之后接 [`FrameMoments::solve`]。
    ///
    /// # Panics
    ///
    /// 同 [`Self::analyze`] 和 [`FrameMoments::solve`]。
    #[cfg(test)]
    pub(crate) fn frame(
        &mut self,
        downmix: &[Box<[f64; PARAMETER_WINDOW]>; N],
        objects: &[Box<[f64; PARAMETER_WINDOW]>],
        routes: &[ObjectRoute<N>],
        noise: &CoreNoise<N>,
    ) -> Vec<DryRow<N>> {
        let [moments] = self
            .analyze(downmix, objects, None)
            .try_into()
            .expect("整窗只有一段");
        moments.solve(routes, noise, AjocQuantization::Fine)
    }

    /// 送入一帧参数窗：`downmix` 依次为 L、R、C、Ls、Rs 的下混，`objects` 按对象顺序给出增益前的本体，
    /// 单位相同。QMF 状态每帧推进一次，返回各参数带的二阶矩。`second_slot` 为 `None` 时 32 个时隙合为一段；
    /// 给出时隙 s 时分为 `[0, s)` 和 `[s, 32)` 两段，依次对应两个数据点（ADR-0014 第 4 条）。二阶矩可加，
    /// 两段之和等于整窗。开启对象协方差时另累加对象之间的二阶矩。
    ///
    /// # Panics
    ///
    /// `objects` 的个数与构造时不同，或 `second_slot` 不在 1–31。调用方按同一对象表构造和送入。
    pub(crate) fn analyze(
        &mut self,
        downmix: &[Box<[f64; PARAMETER_WINDOW]>; N],
        objects: &[Box<[f64; PARAMETER_WINDOW]>],
        second_slot: Option<usize>,
    ) -> Vec<FrameMoments<N>> {
        const SLOTS: usize = PARAMETER_WINDOW / QMF_SUBBANDS;
        assert_eq!(objects.len(), self.objects.len(), "对象数与构造时相同");
        assert!(
            second_slot.is_none_or(|slot| (1..SLOTS).contains(&slot)),
            "第二段从帧内时隙开始"
        );
        let count = objects.len();
        let pairs = count.checked_mul(count).expect("对象数很小");
        let empty = FrameMoments {
            xx: vec![[[0.0; N]; N]; PARAMETER_BANDS],
            sx: vec![vec![[0.0; N]; PARAMETER_BANDS]; count],
            ss: vec![[0.0; PARAMETER_BANDS]; count],
            covariance: self
                .covariance
                .then(|| vec![vec![0.0; pairs]; PARAMETER_BANDS]),
        };
        let mut segments = vec![empty; if second_slot.is_some() { 2 } else { 1 }];
        let mut x = [[Complex::ZERO; QMF_SUBBANDS]; N];
        let mut essences = Vec::with_capacity(count);
        for slot in 0..SLOTS {
            let segment = usize::from(second_slot.is_some_and(|second| slot >= second));
            let FrameMoments {
                xx,
                sx,
                ss,
                covariance,
            } = segments.get_mut(segment).expect("至多两段");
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
            let accumulators = sx.iter_mut().zip(ss.iter_mut());
            essences.clear();
            for ((analysis, input), (moments, powers)) in
                self.objects.iter_mut().zip(objects).zip(accumulators)
            {
                let s = analysis.slot(slot_samples(input, slot));
                for (sb, &band) in self.bands.iter().enumerate() {
                    let value = *s.get(sb).expect("64 个子带");
                    let row = moments.get_mut(usize::from(band)).expect("参数带小于 23");
                    for (entry, xs) in row.iter_mut().zip(&x) {
                        *entry += real_product(value, *xs.get(sb).expect("64 个子带"));
                    }
                    *powers.get_mut(usize::from(band)).expect("参数带小于 23") +=
                        real_product(value, value);
                }
                essences.push(s);
            }
            if let Some(covariance) = covariance {
                accumulate_object_covariance(covariance, &essences, &self.bands);
            }
        }
        for covariance in segments
            .iter_mut()
            .filter_map(|segment| segment.covariance.as_mut())
        {
            for matrix in covariance {
                mirror_upper_triangle(matrix, count);
            }
        }
        segments
    }
}

/// 把一个时隙各对象 QMF 输出的 `Re(s_i s_jᴴ)` 加到所属参数带的上三角（含对角）。
fn accumulate_object_covariance(
    covariance: &mut [Vec<f64>],
    essences: &[[Complex; QMF_SUBBANDS]],
    bands: &[u8; QMF_SUBBANDS],
) {
    let count = essences.len();
    for (i, left) in essences.iter().enumerate() {
        for (j, right) in essences.iter().enumerate().skip(i) {
            let index = i
                .checked_mul(count)
                .and_then(|row| row.checked_add(j))
                .expect("对象数很小");
            for ((&band, &a), &b) in bands.iter().zip(left).zip(right) {
                *covariance
                    .get_mut(usize::from(band))
                    .and_then(|matrix| matrix.get_mut(index))
                    .expect("参数带与对象对") += real_product(a, b);
            }
        }
    }
}

/// 把按行存放的 `count` 阶方阵的上三角复制到下三角。
fn mirror_upper_triangle(matrix: &mut [f64], count: usize) {
    for i in 0..count {
        for j in 0..i {
            let index = |row: usize, column: usize| {
                row.checked_mul(count)
                    .and_then(|start| start.checked_add(column))
                    .expect("对象数很小")
            };
            let upper = *matrix.get(index(j, i)).expect("方阵");
            *matrix.get_mut(index(i, j)).expect("方阵") = upper;
        }
    }
}

/// 一帧参数窗在各参数带上的二阶矩 `R_xx`、`R_sx` 和 `R_ss`，由 [`DryMatrixEstimator::analyze`] 得到。
#[derive(Debug, Clone)]
pub(crate) struct FrameMoments<const N: usize = CORE_CHANNELS> {
    xx: Vec<Matrix<N>>,
    sx: Vec<Vec<Vector<N>>>,
    ss: Vec<[f64; PARAMETER_BANDS]>,
    /// 开启对象协方差时，各参数带对象之间的二阶矩，按行存放的对称方阵。
    covariance: Option<Vec<Vec<f64>>>,
}

impl<const N: usize> FrameMoments<N> {
    /// 按核心量化误差 `noise` 求每个对象的 dry 索引。只读二阶矩，同一帧可按不同的核心量化重复求解
    /// （ADR-0011 第 3 条）。解取 `quantization` 下的最近级，仍以细量化索引表示（ADR-0013 第 2 条）。
    ///
    /// # Panics
    ///
    /// `routes` 的个数与对象数不同。
    pub(crate) fn solve(
        &self,
        routes: &[ObjectRoute<N>],
        noise: &CoreNoise<N>,
        quantization: AjocQuantization,
    ) -> Vec<DryRow<N>> {
        let Self { xx, sx, ss, .. } = self;
        assert_eq!(routes.len(), ss.len(), "每个对象对应一路路由说明");
        let mut rows = vec![[[FINE_DRY_ZERO; PARAMETER_BANDS]; N]; ss.len()];
        for (band, moments) in xx.iter().enumerate() {
            let Some((trace, shared)) = self.normalized_downmix(band, noise) else {
                continue;
            };
            for (((row, cross), powers), &route) in rows.iter_mut().zip(sx).zip(ss).zip(routes) {
                let object_power = *powers.get(band).expect("参数带");
                if object_power == 0.0 {
                    continue;
                }
                let cross = cross.get(band).expect("参数带");
                if let ObjectRoute::Anchor {
                    channel,
                    fixed_gain,
                } = route
                {
                    let power = entry(moments, channel, channel);
                    if power > 0.0 {
                        // 该列 x = g·s。增益在窗中变化时，以实际二阶矩求单列最小二乘解。
                        let reciprocal = fixed_gain.map_or_else(
                            || cross.get(channel).expect("核心声道") / power,
                            |gain| 1.0 / gain.linear(),
                        );
                        let index =
                            nearest_dry_index(reciprocal / (1.0 + REGULARIZATION), quantization);
                        *row.get_mut(channel)
                            .and_then(|bands| bands.get_mut(band))
                            .expect("核心声道和参数带") = index;
                    }
                    continue;
                }
                let indices = if let ObjectRoute::Panned(used) = route {
                    isolated_indices(moments, cross, object_power, &used, quantization)
                } else {
                    dry_indices(
                        &shared,
                        &cross.map(|value| value / trace),
                        object_power / trace,
                        quantization,
                    )
                };
                for (channel, index) in row.iter_mut().zip(indices) {
                    *channel.get_mut(band).expect("参数带") = index;
                }
            }
        }
        rows
    }

    /// 第 `band` 个参数带下混二阶矩的迹 `T` 与按迹归一化的 `A = (R_xx + N) / T`，与 [`Self::solve`] 所用相同：
    /// 只有一个声道有能量时不加核心量化误差 `N`。下混在该带没有能量时返回 `None`。
    pub(crate) fn normalized_downmix(
        &self,
        band: usize,
        noise: &CoreNoise<N>,
    ) -> Option<(f64, Matrix<N>)> {
        let moments = self.xx.get(band).expect("参数带");
        let trace = self.trace(band);
        if trace == 0.0 {
            return None;
        }
        let mut shared = moments.map(|row| row.map(|value| value / trace));
        let rms: Vector<N> = core::array::from_fn(|i| libm::sqrt(entry(&shared, i, i)));
        if rms.iter().filter(|&&value| value > 0.0).count() > 1 {
            // 按 QMF 各列的实际能量换算 ASF 误差。只有一个有能量的声道时沿用原有标量估计。
            let covariance = noise.get(band).expect("参数带");
            for ((row, ratios), left) in shared.iter_mut().zip(covariance).zip(rms) {
                for ((value, ratio), right) in row.iter_mut().zip(ratios).zip(rms) {
                    *value += ratio * (left * right);
                }
            }
        }
        Some((trace, shared))
    }

    /// 第 `band` 个参数带对象之间的二阶矩，按行存放的对象数阶对称方阵；估计器未开启对象协方差时为 `None`。
    pub(crate) fn object_covariance(&self, band: usize) -> Option<&[f64]> {
        self.covariance
            .as_ref()
            .map(|covariance| covariance.get(band).expect("参数带").as_slice())
    }

    /// 对象数。
    pub(crate) fn objects(&self) -> usize {
        self.ss.len()
    }
}

/// 平滑时，前值与本段的下混迹或某个对象的能量相差超过这一倍数（约 6 dB）的参数带只用本段（ADR-0017 第 3 条）。
const SMOOTHING_ENERGY_RATIO: f64 = 4.0;

/// 两个非负能量相差不超过 [`SMOOTHING_ENERGY_RATIO`] 倍。都为零时视为相当，只有一方为零时不相当。
fn comparable_energy(a: f64, b: f64) -> bool {
    a <= SMOOTHING_ENERGY_RATIO * b && b <= SMOOTHING_ENERGY_RATIO * a
}

impl<const N: usize> FrameMoments<N> {
    /// 第 `band` 个参数带下混二阶矩的迹。
    fn trace(&self, band: usize) -> f64 {
        let moments = self.xx.get(band).expect("参数带");
        (0..N).map(|i| entry(moments, i, i)).sum()
    }

    /// 第 `band` 个参数带的下混迹和各对象的能量都与 `previous` 相差不超过 4 倍。
    fn comparable(&self, previous: &Self, band: usize) -> bool {
        let power = |object: &[f64; PARAMETER_BANDS]| *object.get(band).expect("参数带");
        comparable_energy(self.trace(band), previous.trace(band))
            && self
                .ss
                .iter()
                .zip(&previous.ss)
                .all(|(current, before)| comparable_energy(power(current), power(before)))
    }

    /// 第 `band` 个参数带的各项二阶矩取 `weight × previous + (1 − weight) × self`。
    fn blend(&mut self, previous: &Self, band: usize, weight: f64) {
        let keep = 1.0 - weight;
        let mix = |value: &mut f64, before: f64| *value = weight * before + keep * *value;
        for (row, before) in self
            .xx
            .get_mut(band)
            .expect("参数带")
            .iter_mut()
            .zip(previous.xx.get(band).expect("参数带"))
        {
            for (value, &before) in row.iter_mut().zip(before) {
                mix(value, before);
            }
        }
        for (cross, before) in self.sx.iter_mut().zip(&previous.sx) {
            for (value, &before) in cross
                .get_mut(band)
                .expect("参数带")
                .iter_mut()
                .zip(before.get(band).expect("参数带"))
            {
                mix(value, before);
            }
        }
        for (power, before) in self.ss.iter_mut().zip(&previous.ss) {
            mix(
                power.get_mut(band).expect("参数带"),
                *before.get(band).expect("参数带"),
            );
        }
        if let (Some(covariance), Some(before)) = (&mut self.covariance, &previous.covariance) {
            for (value, &before) in covariance
                .get_mut(band)
                .expect("参数带")
                .iter_mut()
                .zip(before.get(band).expect("参数带"))
            {
                mix(value, before);
            }
        }
    }
}

/// dry 二阶矩的递归平滑（ADR-0017 第 2、3 条）。平滑和重置条件是工程选择，规范不规定参数的估计方法。
#[derive(Debug, Clone)]
pub(crate) struct MomentSmoother<const N: usize = CORE_CHANNELS> {
    /// 每段前值的权重 β。
    weight: f64,
    /// 所写的参数带数，其后的存储没有能量。
    bands: usize,
    /// 上一段平滑后的二阶矩。首段之前为 `None`。
    previous: Option<FrameMoments<N>>,
}

impl<const N: usize> MomentSmoother<N> {
    /// 每帧前值的权重为 `strength / (strength + 1)`。每帧分两段时，每段的权重取其平方根，每帧的衰减不变。
    ///
    /// # Panics
    ///
    /// `strength` 为 0，或 `segments` 不是 1 或 2。不平滑时调用方不构造平滑器。
    pub(crate) fn new(strength: u8, segments: usize, bands: AjocBands) -> Self {
        assert!(strength > 0, "不平滑时不构造平滑器");
        let per_frame = f64::from(strength) / (f64::from(strength) + 1.0);
        let weight = match segments {
            1 => per_frame,
            2 => libm::sqrt(per_frame),
            _ => panic!("每帧一或两个数据点"),
        };
        Self {
            weight,
            bands: bands.count(),
            previous: None,
        }
    }

    /// 依次平滑一帧各段的二阶矩。`steady` 与各段一一对应，为假时该段各带都只用本段（元数据改变）。前值为上一段平滑后的
    /// 二阶矩，重置的带取本段。返回各段沿用前值的参数带数之和，只计本段下混有能量的带。
    ///
    /// # Panics
    ///
    /// `steady` 与 `segments` 的个数不同，或各段的对象数与前值不同。
    pub(crate) fn smooth(&mut self, segments: &mut [FrameMoments<N>], steady: &[bool]) -> usize {
        assert_eq!(segments.len(), steady.len(), "每段一个元数据判定");
        let mut smoothed = 0_usize;
        for (current, &steady) in segments.iter_mut().zip(steady) {
            if let Some(previous) = self.previous.as_ref().filter(|_| steady) {
                assert_eq!(previous.objects(), current.objects(), "对象数与前值相同");
                for band in 0..self.bands {
                    if current.comparable(previous, band) {
                        if current.trace(band) > 0.0 {
                            smoothed = smoothed.saturating_add(1);
                        }
                        current.blend(previous, band, self.weight);
                    }
                }
            }
            self.previous = Some(current.clone());
        }
        smoothed
    }
}

/// 以对象实际占用的声道建立子矩阵，消去其他列及其对迹和相干能量的贡献。
fn isolated_indices<const N: usize>(
    moments: &Matrix<N>,
    cross: &Vector<N>,
    power: f64,
    used: &[bool; N],
    quantization: AjocQuantization,
) -> [u8; N] {
    let trace: f64 = used
        .iter()
        .enumerate()
        .filter(|&(_, &active)| active)
        .map(|(i, _)| entry(moments, i, i))
        .sum();
    if trace == 0.0 {
        return [FINE_DRY_ZERO; N];
    }
    let mut scaled = *moments;
    let mut target = *cross;
    for ((row, t), &active) in scaled.iter_mut().zip(&mut target).zip(used) {
        *t = if active { *t / trace } else { 0.0 };
        for (value, &other) in row.iter_mut().zip(used) {
            *value = if active && other { *value / trace } else { 0.0 };
        }
    }
    dry_indices(&scaled, &target, power / trace, quantization)
}

/// `scaled` 为按迹归一化的核心矩阵，共享多列时包含估计的 ASF 误差。目标和对象能量按同一迹归一化。
/// `E = T` 需要分析窗及其历史中的每个下混列都是本体的固定实数倍；位置或增益变化时仍比较两组解。
/// 两组解都取 `quantization` 下的最近级，再与零行按模型误差择优。
fn dry_indices<const N: usize>(
    scaled: &Matrix<N>,
    target: &Vector<N>,
    power: f64,
    quantization: AjocQuantization,
) -> [u8; N] {
    let zero = [FINE_DRY_ZERO; N];
    // 本体在该带没有能量时 R_sx 也为零。
    if power <= 0.0 {
        return zero;
    }
    let coherent = target.iter().map(|value| value * value).sum::<f64>() / power;
    let quantized = |loading: f64| {
        solve_positive_definite(&diagonally_loaded(scaled, loading), target)
            .map(|value| nearest_dry_index(value, quantization))
    };
    let candidates = [
        quantized(REGULARIZATION),
        quantized(REGULARIZATION * coherent.max(COHERENT_ENERGY_FLOOR)),
        zero,
    ];
    let mut best = zero;
    let mut least = f64::INFINITY;
    for candidate in candidates {
        let error = reconstruction_error(scaled, target, power, &candidate);
        if error < least {
            best = candidate;
            least = error;
        }
    }
    best
}

/// 量化系数在该带的预计误差 `c̃ A c̃ᵀ − 2 c̃ (R_sx / T)ᵀ + R_ss / T`，A 含适用于该路由的误差项。
fn reconstruction_error<const N: usize>(
    scaled: &Matrix<N>,
    target: &Vector<N>,
    power: f64,
    indices: &[u8; N],
) -> f64 {
    let coefficients = indices.map(|index| fine_dry_value(index).expect("表 30 的细量化索引"));
    let dot = |a: &Vector<N>, b: &Vector<N>| a.iter().zip(b).map(|(x, y)| x * y).sum::<f64>();
    let quadratic = scaled
        .iter()
        .zip(&coefficients)
        .map(|(row, coefficient)| coefficient * dot(row, &coefficients))
        .sum::<f64>();
    quadratic - 2.0 * dot(&coefficients, target) + power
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

/// 对归一化的矩阵加正则项 `μI`。
fn diagonally_loaded<const N: usize>(scaled: &Matrix<N>, loading: f64) -> Matrix<N> {
    let mut system = *scaled;
    for (index, row) in system.iter_mut().enumerate() {
        *row.get_mut(index).expect("方阵") += loading;
    }
    system
}

fn entry<const N: usize>(matrix: &Matrix<N>, row: usize, column: usize) -> f64 {
    *matrix
        .get(row)
        .and_then(|row| row.get(column))
        .expect("下标在布局内")
}

/// 用 Cholesky 分解 `A = L Lᵀ` 解 `A c = b`。`A` 对称，对角线已加不小于 10⁻¹³ 的 μ，因而正定，主元为正。
fn solve_positive_definite<const N: usize>(system: &Matrix<N>, target: &Vector<N>) -> Vector<N> {
    let mut lower = [[0.0; N]; N];
    for i in 0..N {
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
                .expect("下标在布局内") = value;
        }
    }
    let mut forward = [0.0; N];
    for i in 0..N {
        let sum: f64 = (0..i)
            .map(|k| entry(&lower, i, k) * forward.get(k).expect("下标在布局内"))
            .sum();
        *forward.get_mut(i).expect("下标在布局内") =
            (target.get(i).expect("下标在布局内") - sum) / entry(&lower, i, i);
    }
    let mut solution = [0.0; N];
    for i in (0..N).rev() {
        let sum: f64 = (0..N)
            .filter(|&k| k > i)
            .map(|k| entry(&lower, k, i) * solution.get(k).expect("下标在布局内"))
            .sum();
        *solution.get_mut(i).expect("下标在布局内") =
            (forward.get(i).expect("下标在布局内") - sum) / entry(&lower, i, i);
    }
    solution
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::downmix::pan_5_0;
    use crate::oamd::ObjectPosition;
    use core::f64::consts::PI;

    const LOSSLESS: CoreNoise = [[[0.0; CORE_CHANNELS]; CORE_CHANNELS]; PARAMETER_BANDS];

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

    /// 较少的参数带把表 28 中相邻的 23 带合并（ADR-0012 第 2 条）。同一输入下，每个粗带的三种二阶矩等于其成员带
    /// 之和，成员关系由两列在同一子带上的取值得出。所写带数之外的存储保持为零。
    #[test]
    fn coarse_bands_sum_the_moments_of_their_member_bands() {
        let essences = [tone(3, 0), tone(17, 0), tone(40, 0)];
        let gains = [
            [0.8, 0.2, 0.0, 0.0, 0.0],
            [0.0, 0.5, 0.5, 0.0, 0.3],
            [0.1, 0.0, 0.0, 0.7, 0.7],
        ];
        let objects: Vec<_> = essences.iter().map(AsRef::as_ref).zip(gains).collect();
        let downmix = mix(&objects);
        let full = AjocBands::FULL.subband_bands();
        for bands in [15, 12, 9, 7, 5, 3, 1] {
            let coarse_bands = AjocBands::new(bands).expect("表 78 的带数");
            let coarse = coarse_bands.subband_bands();
            let mut fine_estimator = DryMatrixEstimator::new(3, AjocBands::FULL);
            let mut coarse_estimator = DryMatrixEstimator::new(3, coarse_bands);
            for _ in 0..2 {
                let [fine]: [FrameMoments; 1] = fine_estimator
                    .analyze(&downmix, &essences, None)
                    .try_into()
                    .expect("整窗只有一段");
                let [merged]: [FrameMoments; 1] = coarse_estimator
                    .analyze(&downmix, &essences, None)
                    .try_into()
                    .expect("整窗只有一段");
                let mut xx = vec![[[0.0; CORE_CHANNELS]; CORE_CHANNELS]; PARAMETER_BANDS];
                let mut sx = vec![vec![[0.0; CORE_CHANNELS]; PARAMETER_BANDS]; 3];
                let mut ss = vec![[0.0; PARAMETER_BANDS]; 3];
                for band in 0..PARAMETER_BANDS {
                    let subband = full
                        .iter()
                        .position(|&b| usize::from(b) == band)
                        .expect("每个 23 带都有子带");
                    let target = usize::from(*coarse.get(subband).expect("64 个子带"));
                    let add = |sum: &mut f64, value: f64| *sum += value;
                    for (row, fine_row) in xx
                        .get_mut(target)
                        .expect("粗带")
                        .iter_mut()
                        .zip(fine.xx.get(band).expect("细带"))
                    {
                        for (sum, &value) in row.iter_mut().zip(fine_row) {
                            add(sum, value);
                        }
                    }
                    for (object, (cross, power)) in sx.iter_mut().zip(&mut ss).enumerate() {
                        let fine_cross =
                            fine.sx.get(object).and_then(|c| c.get(band)).expect("细带");
                        for (sum, &value) in cross
                            .get_mut(target)
                            .expect("粗带")
                            .iter_mut()
                            .zip(fine_cross)
                        {
                            add(sum, value);
                        }
                        let fine_power =
                            fine.ss.get(object).and_then(|p| p.get(band)).expect("细带");
                        add(power.get_mut(target).expect("粗带"), *fine_power);
                    }
                }
                let close =
                    |a: f64, b: f64| (a - b).abs() <= 1e-9 * a.abs().max(b.abs()).max(1e-12);
                let flat = |m: &[[f64; CORE_CHANNELS]; CORE_CHANNELS]| {
                    m.iter().flatten().copied().collect::<Vec<_>>()
                };
                for (band, (expected, found)) in xx.iter().zip(&merged.xx).enumerate() {
                    assert!(
                        flat(expected)
                            .iter()
                            .zip(flat(found))
                            .all(|(&a, b)| close(a, b)),
                        "{bands} 带第 {band} 带的 R_xx"
                    );
                    if band >= bands {
                        assert!(flat(found).iter().all(|&value| value == 0.0));
                    }
                }
                for (expected, found) in sx.iter().zip(&merged.sx) {
                    for (a, b) in expected.iter().flatten().zip(found.iter().flatten()) {
                        assert!(close(*a, *b), "{bands} 带的 R_sx");
                    }
                }
                for (expected, found) in ss.iter().zip(&merged.ss) {
                    for (a, b) in expected.iter().zip(found) {
                        assert!(close(*a, *b), "{bands} 带的 R_ss");
                    }
                }
            }
        }
    }

    /// 两段的二阶矩之和等于整窗（ADR-0014 第 4 条）。同一输入按整窗和三种分段送入两个估计器，连续两帧各段之和与整窗
    /// 只差浮点舍入，QMF 状态照常跨帧推进；分段点之前的时隙全部计入第一段。
    #[test]
    fn split_moments_add_up_to_the_whole_window() {
        let essences = [tone(3, 0), tone(17, 0), tone(40, 0)];
        let gains = [
            [0.8, 0.2, 0.0, 0.0, 0.0],
            [0.0, 0.5, 0.5, 0.0, 0.3],
            [0.1, 0.0, 0.0, 0.7, 0.7],
        ];
        let objects: Vec<_> = essences.iter().map(AsRef::as_ref).zip(gains).collect();
        let downmix = mix(&objects);
        let close = |a: f64, b: f64| (a - b).abs() <= 1e-9 * a.abs().max(b.abs()).max(1e-12);
        for second in [1, 16, 31] {
            let mut whole = DryMatrixEstimator::new(3, AjocBands::FULL);
            let mut split = DryMatrixEstimator::new(3, AjocBands::FULL);
            for frame in 0..2 {
                let [full]: [FrameMoments; 1] = whole
                    .analyze(&downmix, &essences, None)
                    .try_into()
                    .expect("整窗只有一段");
                let [first, later]: [FrameMoments; 2] = split
                    .analyze(&downmix, &essences, Some(second))
                    .try_into()
                    .expect("两段");
                let label = format!("第 {frame} 帧从时隙 {second} 分段");
                let sum = |a: &[f64], b: &[f64], c: &[f64]| {
                    a.iter().zip(b).zip(c).all(|((&a, &b), &c)| close(a, b + c))
                };
                let flat_xx =
                    |m: &FrameMoments| m.xx.iter().flatten().flatten().copied().collect::<Vec<_>>();
                let flat_sx =
                    |m: &FrameMoments| m.sx.iter().flatten().flatten().copied().collect::<Vec<_>>();
                let flat_ss = |m: &FrameMoments| m.ss.iter().flatten().copied().collect::<Vec<_>>();
                assert!(
                    sum(&flat_xx(&full), &flat_xx(&first), &flat_xx(&later)),
                    "{label} 的 R_xx"
                );
                assert!(
                    sum(&flat_sx(&full), &flat_sx(&first), &flat_sx(&later)),
                    "{label} 的 R_sx"
                );
                assert!(
                    sum(&flat_ss(&full), &flat_ss(&first), &flat_ss(&later)),
                    "{label} 的 R_ss"
                );
                // 每段都有能量，第二段的时隙越少能量越小。
                let energy = |m: &FrameMoments| flat_ss(m).iter().sum::<f64>();
                assert!(energy(&first) > 0.0 && energy(&later) > 0.0, "{label}");
                if frame == 1 {
                    let ratio = energy(&first) / energy(&later);
                    let slots = second as f64 / (32 - second) as f64;
                    assert!(
                        (ratio / slots - 1.0).abs() < 0.05,
                        "{label}：{ratio} 与 {slots}"
                    );
                }
            }
        }
    }

    /// 参数窗的长度决定路由判定的末个采样（ADR-0014 第 4 条）：对象 0 在采样 6432 从左前跳到左后，两路都只有它。
    /// 半窗 `[W − 576, W + 1023]` 不含跳变时单独占用左前，含跳变时为占用两路的声像；整窗从同一起点起就含跳变。
    /// 跳变后满 576 个采样的半窗只看到左后。
    #[test]
    fn object_routes_follow_the_window_length() {
        use crate::scene::{Event, GainRamps, RoomPosition};
        let mut moving = front_object(-1.0);
        moving.position.events.push(Event {
            sample: 6432,
            duration: 0,
            target: RoomPosition {
                x: -1.0,
                y: 0.0,
                z: 0.0,
            },
        });
        let schedule =
            ObjectSchedule::new(&[moving, front_object(1.0)], GainRamps::Reject).expect("跳变合法");
        let anchor = |channel| ObjectRoute::Anchor {
            channel,
            fixed_gain: Some(ObjectGain::UNITY),
        };
        let panned = ObjectRoute::Panned([true, false, false, true, false]);
        let half = PARAMETER_WINDOW / 2;
        assert_eq!(
            object_routes::<CORE_CHANNELS>(&schedule, 5408, half, 20_000),
            [anchor(0), anchor(1)]
        );
        assert_eq!(
            object_routes::<CORE_CHANNELS>(&schedule, 5409, half, 20_000),
            [panned, anchor(1)]
        );
        assert_eq!(
            object_routes::<CORE_CHANNELS>(&schedule, 5408, PARAMETER_WINDOW, 20_000),
            [panned, anchor(1)]
        );
        assert_eq!(
            object_routes::<CORE_CHANNELS>(&schedule, 6432, half, 20_000),
            [panned, anchor(1)]
        );
        assert_eq!(
            object_routes::<CORE_CHANNELS>(&schedule, 7007, half, 20_000),
            [panned, anchor(1)]
        );
        assert_eq!(
            object_routes::<CORE_CHANNELS>(&schedule, 7008, half, 20_000),
            [anchor(3), anchor(1)]
        );
    }

    #[test]
    fn mute_and_unmute_respect_the_qmf_support() {
        use crate::scene::{Event, GainRamps};

        let mut gated = front_object(0.0);
        gated.gain_db.events = vec![
            Event {
                sample: 8192,
                duration: 0,
                target: f64::NEG_INFINITY,
            },
            Event {
                sample: 12_288,
                duration: 0,
                target: 0.0,
            },
        ];
        let schedule = ObjectSchedule::new(&[front_object(0.0), gated], GainRamps::Reject).unwrap();
        let routes = |start| object_routes::<CORE_CHANNELS>(&schedule, start, 1024, 16_384);
        let shared = [ObjectRoute::Shared; 2];
        let gated = [
            ObjectRoute::Anchor {
                channel: 2,
                fixed_gain: Some(ObjectGain::UNITY),
            },
            ObjectRoute::NotInDownmix,
        ];
        assert_eq!(routes(8192 + 575), shared);
        assert_eq!(routes(8192 + 576), gated);
        assert_eq!(routes(12_288 - 1024), gated);
        assert_eq!(routes(12_288 - 1023), shared);
    }

    fn at(x: u8, y: u8) -> ObjectPosition {
        ObjectPosition::new(x, y, 0).expect("坐标在网格上")
    }

    /// 第 `frames` 帧的估计结果，前面的帧使 QMF 进入稳态。
    fn steady(objects: &[(usize, [f64; CORE_CHANNELS])], frames: usize) -> Vec<DryRow> {
        let mut estimator = DryMatrixEstimator::new(objects.len(), AjocBands::FULL);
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
            rows = estimator.frame(
                &mix(&mixed),
                &essences,
                &vec![ObjectRoute::Shared; objects.len()],
                &LOSSLESS,
            );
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

    /// 五个对象各在一个扬声器、各占一个参数带：在参数带 16–20 内只用本对象所在的一列，其余列为 50，
    /// 在自己的带内取单位系数的最近级 60。其他对象的带里，该列只含本对象的泄漏，按重建误差取 50 到 60 之间的级。
    /// 核心声道顺序因此决定了矩阵的列。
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
                    let index = *values.get(band).expect("参数带");
                    let context = format!("对象 {object} 带 {band} 列 {channel}：{index}");
                    if channel != object {
                        assert_eq!(index, 50, "{context}");
                    } else if other == object {
                        assert_eq!(index, 60, "{context}");
                    } else {
                        assert!((50..=60).contains(&index), "{context}");
                    }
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
        let routes =
            object_routes::<CORE_CHANNELS>(&schedule, 0, PARAMETER_WINDOW, PARAMETER_WINDOW as u64);
        let mut estimator = DryMatrixEstimator::new(2, AjocBands::FULL);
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
            let rows = estimator.frame(&core, &objects, &routes, &LOSSLESS);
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
        let separate = [0, 1].map(|channel| ObjectRoute::Anchor {
            channel,
            fixed_gain: Some(ObjectGain::UNITY),
        });
        assert_eq!(
            object_routes::<CORE_CHANNELS>(&schedule, 4096 + 575, PARAMETER_WINDOW, 10000),
            [ObjectRoute::Shared; 2]
        );
        assert_eq!(
            object_routes::<CORE_CHANNELS>(&schedule, 4096 + 576, PARAMETER_WINDOW, 10000),
            separate
        );
        assert_eq!(
            object_routes::<CORE_CHANNELS>(&schedule, 8192 - 2048, PARAMETER_WINDOW, 10000),
            separate
        );
        assert_eq!(
            object_routes::<CORE_CHANNELS>(&schedule, 8192 - 2047, PARAMETER_WINDOW, 10000),
            [ObjectRoute::Shared; 2]
        );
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
            object_routes::<CORE_CHANNELS>(&schedule, -736, PARAMETER_WINDOW, 1),
            [0, 1].map(|channel| ObjectRoute::Anchor {
                channel,
                fixed_gain: Some(ObjectGain::UNITY)
            })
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
        let only = object_routes::<CORE_CHANNELS>(&schedule, 0, PARAMETER_WINDOW, 1024);
        assert_eq!(
            only,
            [ObjectRoute::Anchor {
                channel: 2,
                fixed_gain: Some(ObjectGain::from_db(12).unwrap())
            }]
        );
    }

    /// 不相关对象在稳态带内的二阶矩，单位增益：`R_xx = Σ P p pᵀ`、`R_sx = P p`、`R_ss = P`，均除以迹。
    /// 返回 `R_xx / T` 和各对象的 `(R_sx / T, R_ss / T)`。
    fn analytic(objects: &[(ObjectPosition, f64)]) -> (Matrix, Vec<(Vector, f64)>) {
        let pans: Vec<_> = objects
            .iter()
            .map(|&(position, power)| (pan_5_0(position), power))
            .collect();
        let mut moments = [[0.0; CORE_CHANNELS]; CORE_CHANNELS];
        for (pan, power) in &pans {
            for (row, pi) in moments.iter_mut().zip(pan) {
                for (value, pj) in row.iter_mut().zip(pan) {
                    *value += power * pi * pj;
                }
            }
        }
        let trace: f64 = (0..CORE_CHANNELS).map(|i| entry(&moments, i, i)).sum();
        let scaled = moments.map(|row| row.map(|value| value / trace));
        let objects = pans
            .iter()
            .map(|(pan, power)| (pan.map(|p| power * p / trace), power / trace))
            .collect();
        (scaled, objects)
    }

    fn solved(scaled: &Matrix, target: &Vector, loading: f64) -> [u8; CORE_CHANNELS] {
        solve_positive_definite(&diagonally_loaded(scaled, loading), target)
            .map(|value| nearest_dry_index(value, AjocQuantization::Fine))
    }

    /// 弱对象在 L、C 之间，强对象独占 R，同带且不相关。只按迹缩放时，弱对象的系数随功率比缩小，−46 dB 时量化为零。
    /// 择优后各功率比都与弱对象单独存在时相同，即 `p / (1 + λ)` 的最近级（`tools/check_ajoc_dry_quantization.py` 的单对象预测）。
    #[test]
    fn a_weak_panned_object_keeps_its_isolated_indices_beside_a_loud_separate_one() {
        let weak = at(8, 0);
        let (alone, single) = analytic(&[(weak, 1.0)]);
        let [(target, power)] = single.as_slice() else {
            panic!("一个对象")
        };
        let isolated = dry_indices(&alone, target, *power, AjocQuantization::Fine);
        assert_eq!(isolated, [59, 50, 54, 50, 50]);
        for below_db in [20.0, 30.0, 46.0] {
            let weak_power = libm::pow(10.0, -below_db / 10.0);
            let (scaled, pair) = analytic(&[(weak, weak_power), (at(62, 0), 1.0)]);
            let [(target, power), (loud_target, loud_power)] = pair.as_slice() else {
                panic!("两个对象")
            };
            assert_eq!(
                dry_indices(&scaled, target, *power, AjocQuantization::Fine),
                isolated,
                "低 {below_db} dB"
            );
            assert_eq!(
                dry_indices(&scaled, loud_target, *loud_power, AjocQuantization::Fine),
                [50, 60, 50, 50, 50]
            );
            if below_db == 46.0 {
                assert_eq!(
                    solved(&scaled, target, REGULARIZATION),
                    [FINE_DRY_ZERO; CORE_CHANNELS]
                );
            }
        }
    }

    /// 弱对象 (8, 0) 与强对象 (10, 0) 的声像几乎相同。只按相干能量缩放时，分离两者需要超出码表的系数，
    /// 量化后强对象大量进入弱对象。择优在 −10 dB 时保留按迹的解；−30 dB 时两解都比静音差，写全零。
    #[test]
    fn nearly_coincident_objects_never_reconstruct_worse_than_silence() {
        for (below_db, keeps_trace) in [(10.0, true), (30.0, false)] {
            let weak_power = libm::pow(10.0, -below_db / 10.0);
            let (scaled, pair) = analytic(&[(at(8, 0), weak_power), (at(10, 0), 1.0)]);
            let [(target, power), _] = pair.as_slice() else {
                panic!("两个对象")
            };
            let coherent = target.iter().map(|value| value * value).sum::<f64>() / power;
            let own = solved(&scaled, target, REGULARIZATION * coherent);
            assert!(own.contains(&0) || own.contains(&100), "{own:?}");
            let error = |indices: &[u8; CORE_CHANNELS]| {
                reconstruction_error(&scaled, target, *power, indices)
            };
            let chosen = dry_indices(&scaled, target, *power, AjocQuantization::Fine);
            assert!(error(&chosen) <= *power && error(&chosen) < error(&own));
            let expected = if keeps_trace {
                solved(&scaled, target, REGULARIZATION)
            } else {
                [FINE_DRY_ZERO; CORE_CHANNELS]
            };
            assert_eq!(chosen, expected, "低 {below_db} dB");
        }
    }

    /// 两路的相干性随相位变化。声像和实际占用的列决定了弱对象可从 L/C 单独取回。
    #[test]
    fn disjoint_panned_object_keeps_its_own_columns_at_every_phase() {
        let frequency = 375.0 * 44.5;
        let window = |amplitude: f64, phase: f64, first: usize| -> Box<[f64; PARAMETER_WINDOW]> {
            Box::new(core::array::from_fn(|n| {
                let time = first.saturating_add(n) as f64 / 48_000.0;
                amplitude * libm::sin(2.0 * PI * frequency * time + phase)
            }))
        };
        let weak = front_object(8.0 / 31.0 - 1.0);
        let schedule = crate::scene::ObjectSchedule::new(
            &[weak.clone(), front_object(1.0)],
            crate::scene::GainRamps::Reject,
        )
        .unwrap();
        let routes = object_routes::<CORE_CHANNELS>(&schedule, 0, PARAMETER_WINDOW, 6144);
        assert_eq!(
            routes.first(),
            Some(&ObjectRoute::Panned([true, false, true, false, false]))
        );
        for phase in [0.0, PI / 4.0, PI / 2.0] {
            let mut estimator = DryMatrixEstimator::new(2, AjocBands::FULL);
            let mut rows = Vec::new();
            for k in 0..3_usize {
                let first = k.saturating_mul(PARAMETER_WINDOW);
                let objects = [window(80.0, phase, first), window(16000.0, 0.0, first)];
                let [weak, loud] = &objects;
                let core = mix(&[(weak, pan_5_0(at(8, 0))), (loud, pan_5_0(at(62, 0)))]);
                rows = estimator.frame(&core, &objects, &routes, &LOSSLESS);
            }
            let [weak, loud] = rows.as_slice() else {
                panic!("两个对象")
            };
            let band = |row: &DryRow| row.map(|bands| *bands.get(21).expect("参数带"));
            assert_eq!(band(weak), [59, 50, 54, 50, 50], "相位 {phase}");
            assert_eq!(band(loud), [50, 60, 50, 50, 50]);
        }
        // 第二个对象改到 L 时，只有 C 仍然空闲，整个 L/C 子矩阵已无法单独使用。
        let overlapping = crate::scene::ObjectSchedule::new(
            &[weak, front_object(-1.0)],
            crate::scene::GainRamps::Reject,
        )
        .unwrap();
        assert_eq!(
            object_routes::<CORE_CHANNELS>(&overlapping, 0, PARAMETER_WINDOW, 6144),
            [ObjectRoute::Shared; 2]
        );
    }

    #[test]
    fn asf_residuals_preserve_signed_correlation_and_parameter_band_boundaries() {
        let mut spectra = vec![([0.0; LONG_BLOCK_LINES], [0.0; LONG_BLOCK_LINES]); CORE_CHANNELS];
        let [left, right, centre, ..] = spectra.as_mut_slice() else {
            panic!("五路核心")
        };
        // 子带 11 的最后一条谱线。L/C 的原谱分别为 4、2，误差为 +1、−1。
        for ((original, decoded), x, y) in [(left, 4.0, 5.0), (centre, 2.0, 1.0)] {
            *original.get_mut(383).unwrap() = x;
            *decoded.get_mut(383).unwrap() = y;
        }
        // 子带 12 和 13 同属参数带 12，两条谱线合计原谱能量 25，误差能量 9。
        let (original, decoded) = right;
        *original.get_mut(384).unwrap() = 3.0;
        *original.get_mut(416).unwrap() = 4.0;
        *decoded.get_mut(416).unwrap() = 4.0;
        let noise = relative_core_noise(&spectra, AjocBands::FULL);
        let first = noise.get(11).unwrap();
        assert_eq!(entry(first, 0, 0), 1.0 / 16.0);
        assert_eq!(entry(first, 0, 2), -1.0 / 8.0);
        assert_eq!(entry(first, 2, 0), -1.0 / 8.0);
        assert_eq!(entry(first, 2, 2), 1.0 / 4.0);
        assert_eq!(entry(first, 0, 1), 0.0);
        assert_eq!(entry(noise.get(12).unwrap(), 1, 1), 9.0 / 25.0);
        assert_eq!(noise.get(10), LOSSLESS.get(10));
    }

    /// 全静音时每个带的 T 都为 0，全部写 50。
    #[test]
    fn silence_writes_zero_everywhere() {
        let mut estimator = DryMatrixEstimator::new(2, AjocBands::FULL);
        let silent = || Box::new([0.0; PARAMETER_WINDOW]);
        let rows = estimator.frame(
            &core::array::from_fn(|_| silent()),
            &[silent(), silent()],
            &[ObjectRoute::Shared; 2],
            &LOSSLESS,
        );
        assert_eq!(
            rows,
            vec![[[FINE_DRY_ZERO; PARAMETER_BANDS]; CORE_CHANNELS]; 2]
        );
    }

    #[test]
    fn a_silent_object_has_a_zero_row_when_another_object_occupies_its_band() {
        let mut estimator = DryMatrixEstimator::new(2, AjocBands::FULL);
        let objects = [Box::new([0.0; PARAMETER_WINDOW]), tone(44, 0)];
        let [_, sounding] = &objects;
        let core = mix(&[(sounding, pan_5_0(at(8, 0)))]);
        let rows = estimator.frame(&core, &objects, &[ObjectRoute::Shared; 2], &LOSSLESS);
        let [silent, active] = rows.as_slice() else {
            panic!("两个对象")
        };
        assert_eq!(*silent, [[FINE_DRY_ZERO; PARAMETER_BANDS]; CORE_CHANNELS]);
        assert!(
            active
                .iter()
                .any(|column| column.get(21) != Some(&FINE_DRY_ZERO))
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

    /// 线性同余发生器的白噪声，取值在 `[−0.5, 0.5)`。
    fn white(seed: u64, length: usize) -> Vec<f64> {
        let mut state = seed;
        (0..length)
            .map(|_| {
                state = state
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407);
                let high = u32::try_from(state >> 40).expect("高 24 位");
                f64::from(high) / 16_777_216.0 - 0.5
            })
            .collect()
    }

    /// 连续信号的第 `frame` 个参数窗。
    fn window_of(signal: &[f64], frame: usize) -> Box<[f64; PARAMETER_WINDOW]> {
        let start = frame.checked_mul(PARAMETER_WINDOW).expect("帧号很小");
        Box::new(core::array::from_fn(|n| {
            *signal.get(start.saturating_add(n)).expect("信号足够长")
        }))
    }

    /// 逐项比较两组二阶矩在 `bands` 中的参数带，相对误差不超过 10⁻¹²。
    fn assert_moments_close(
        found: &FrameMoments,
        expected: &FrameMoments,
        bands: core::ops::Range<usize>,
        what: &str,
    ) {
        let close = |a: f64, b: f64| (a - b).abs() <= 1e-12 * a.abs().max(b.abs()).max(1e-300);
        for band in bands {
            let pairs = found
                .xx
                .get(band)
                .expect("参数带")
                .iter()
                .flatten()
                .zip(expected.xx.get(band).expect("参数带").iter().flatten());
            for (a, b) in pairs {
                assert!(close(*a, *b), "{what} 第 {band} 带的 R_xx：{a} 与 {b}");
            }
            for (cross, want) in found.sx.iter().zip(&expected.sx) {
                for (a, b) in cross
                    .get(band)
                    .expect("参数带")
                    .iter()
                    .zip(want.get(band).expect("参数带"))
                {
                    assert!(close(*a, *b), "{what} 第 {band} 带的 R_sx");
                }
            }
            for (power, want) in found.ss.iter().zip(&expected.ss) {
                let (a, b) = (
                    power.get(band).expect("参数带"),
                    want.get(band).expect("参数带"),
                );
                assert!(close(*a, *b), "{what} 第 {band} 带的 R_ss");
            }
            match (&found.covariance, &expected.covariance) {
                (Some(found), Some(expected)) => {
                    for (a, b) in found
                        .get(band)
                        .expect("参数带")
                        .iter()
                        .zip(expected.get(band).expect("参数带"))
                    {
                        assert!(close(*a, *b), "{what} 第 {band} 带的对象二阶矩");
                    }
                }
                (None, None) => {}
                _ => panic!("{what} 的对象二阶矩不一致"),
            }
        }
    }

    /// `Σ wᵢ Mᵢ`，逐项累加各组二阶矩。
    fn weighted_sum(parts: &[(f64, &FrameMoments)]) -> FrameMoments {
        let (_, first) = parts.first().expect("至少一组");
        let mut sum = (*first).clone();
        let scale = |value: &mut f64| *value = 0.0;
        sum.xx.iter_mut().flatten().flatten().for_each(scale);
        sum.sx.iter_mut().flatten().flatten().for_each(scale);
        sum.ss.iter_mut().flatten().for_each(scale);
        if let Some(covariance) = &mut sum.covariance {
            covariance.iter_mut().flatten().for_each(scale);
        }
        for &(weight, moments) in parts {
            for (a, b) in sum
                .xx
                .iter_mut()
                .flatten()
                .flatten()
                .zip(moments.xx.iter().flatten().flatten())
            {
                *a += weight * b;
            }
            for (a, b) in sum
                .sx
                .iter_mut()
                .flatten()
                .flatten()
                .zip(moments.sx.iter().flatten().flatten())
            {
                *a += weight * b;
            }
            for (a, b) in sum.ss.iter_mut().flatten().zip(moments.ss.iter().flatten()) {
                *a += weight * b;
            }
            if let (Some(a), Some(b)) = (&mut sum.covariance, &moments.covariance) {
                for (a, b) in a.iter_mut().flatten().zip(b.iter().flatten()) {
                    *a += weight * b;
                }
            }
        }
        sum
    }

    /// 平滑等于闭式 `M̄_t = βᵗ M_0 + (1 − β) Σ_{j=1..t} β^{t−j} M_j`（ADR-0017 第 2 条），每段 `β` 为每帧
    /// `n/(n + 1)`，两段时取其平方根。三个不相关的白噪声对象按共享声道的增益混合，能量逐帧只有随机起伏，没有带被重置；
    /// 首帧只用于 QMF 预热。对象之间的二阶矩一并平滑，每帧返回的平滑带数为各段的 23 带，首段之前没有前值。
    #[test]
    fn smoothing_follows_the_closed_form_recursion() {
        let frames = 7;
        let length = frames * PARAMETER_WINDOW;
        let signals = [white(1, length), white(2, length), white(3, length)];
        let gains = [
            [0.8, 0.2, 0.0, 0.0, 0.0],
            [0.0, 0.5, 0.5, 0.0, 0.3],
            [0.1, 0.0, 0.0, 0.7, 0.7],
        ];
        for strength in [1_u8, 3, 15] {
            for second_slot in [None, Some(16)] {
                let segments = if second_slot.is_some() { 2 } else { 1 };
                let mut estimator =
                    DryMatrixEstimator::new(3, AjocBands::FULL).with_object_covariance();
                let mut smoother = MomentSmoother::new(strength, segments, AjocBands::FULL);
                let per_frame = f64::from(strength) / (f64::from(strength) + 1.0);
                let weight = if segments == 2 {
                    libm::sqrt(per_frame)
                } else {
                    per_frame
                };
                let mut raw = Vec::new();
                for frame in 0..frames {
                    let essences: Vec<_> = signals
                        .iter()
                        .map(|signal| window_of(signal, frame))
                        .collect();
                    let objects: Vec<_> = essences.iter().map(AsRef::as_ref).zip(gains).collect();
                    let segments_of_frame =
                        estimator.analyze(&mix(&objects), &essences, second_slot);
                    if frame == 0 {
                        continue;
                    }
                    let mut smoothed = segments_of_frame.clone();
                    let count = smoother.smooth(&mut smoothed, &vec![true; segments]);
                    let expected_count = if frame == 1 { segments - 1 } else { segments } * 23;
                    assert_eq!(count, expected_count, "n = {strength}，第 {frame} 帧");
                    for (current, found) in segments_of_frame.into_iter().zip(&smoothed) {
                        raw.push(current);
                        let t = raw.len() - 1;
                        let mut parts =
                            vec![(libm::pow(weight, t as f64), raw.first().expect("首段"))];
                        for (j, moments) in raw.iter().enumerate().skip(1) {
                            parts.push((
                                (1.0 - weight) * libm::pow(weight, (t - j) as f64),
                                moments,
                            ));
                        }
                        assert_moments_close(
                            found,
                            &weighted_sum(&parts),
                            0..PARAMETER_BANDS,
                            &format!("n = {strength}，{segments} 段，第 {t} 段"),
                        );
                    }
                }
            }
        }
    }

    /// 各带下混二阶矩只有 L 的自相关，即迹 `traces[b]`；对象 o 的 `R_ss` 与 `R_sx` 的 L 列取 `powers[o][b]`，其余为零。
    /// 各值都能精确表示，4 倍的边界不受舍入影响。
    fn synthetic(traces: &[f64], powers: &[&[f64]]) -> FrameMoments {
        let value = |values: &[f64], band: usize| values.get(band).copied().unwrap_or(0.0);
        FrameMoments {
            xx: (0..PARAMETER_BANDS)
                .map(|band| {
                    core::array::from_fn(|i| {
                        core::array::from_fn(|j| {
                            if i == 0 && j == 0 {
                                value(traces, band)
                            } else {
                                0.0
                            }
                        })
                    })
                })
                .collect(),
            sx: powers
                .iter()
                .map(|object| {
                    (0..PARAMETER_BANDS)
                        .map(|band| {
                            core::array::from_fn(|i| if i == 0 { value(object, band) } else { 0.0 })
                        })
                        .collect()
                })
                .collect(),
            ss: powers
                .iter()
                .map(|object| core::array::from_fn(|band| value(object, band)))
                .collect(),
            covariance: None,
        }
    }

    /// 能量相差超过 4 倍的参数带单独重置（ADR-0017 第 3 条）。第 0 带下混迹升 5 倍而对象只升 2 倍、第 2 带下混迹
    /// 不变而对象 1 降为 1/5、第 4 带从无到有，均只用本段；第 1 带下混迹升 3.9 倍、对象升 4 倍，第 5 带下混迹和
    /// 对象 0 恰为 1/4，照常平滑；第 3 带前后都为零，不计数。
    /// 前值是上一段平滑后的值；元数据改变时各带都只用本段，返回 0。
    #[test]
    fn energy_jumps_reset_only_their_bands() {
        let weight = 0.75;
        let previous = synthetic(
            &[1.0, 1.0, 1.0, 0.0, 0.0, 1.0],
            &[
                &[0.5, 0.5, 0.5, 0.0, 0.0, 0.5],
                &[0.25, 0.25, 0.25, 0.0, 0.0, 0.25],
            ],
        );
        let current = synthetic(
            &[5.0, 3.9, 1.0, 0.0, 1.0, 0.25],
            &[
                &[1.0, 2.0, 0.5, 0.0, 0.6, 0.125],
                &[0.5, 1.0, 0.05, 0.0, 0.3, 0.125],
            ],
        );
        let blend = |before: &FrameMoments, now: &FrameMoments| {
            weighted_sum(&[(weight, before), (1.0 - weight, now)])
        };
        let mut smoother = MomentSmoother::new(3, 1, AjocBands::FULL);
        let mut first = [previous.clone()];
        assert_eq!(smoother.smooth(&mut first, &[true]), 0, "首段之前没有前值");
        let [first] = &first;
        assert_moments_close(first, &previous, 0..PARAMETER_BANDS, "首段");
        let mut second = [current.clone()];
        assert_eq!(smoother.smooth(&mut second, &[true]), 2);
        let [second] = &second;
        let smoothed = blend(&previous, &current);
        for band in 0..PARAMETER_BANDS {
            let expected = if [1, 5].contains(&band) {
                &smoothed
            } else {
                &current
            };
            assert_moments_close(second, expected, band..band + 1, "第二段");
        }
        // 第三段与第二段相同：平滑带的前值是上一段平滑后的值，重置带的前值是本段。
        let mut third = [current.clone()];
        assert_eq!(smoother.smooth(&mut third, &[true]), 5);
        let [third] = &third;
        assert_moments_close(
            third,
            &blend(second, &current),
            0..PARAMETER_BANDS,
            "第三段",
        );
        let mut reset = [previous.clone()];
        assert_eq!(smoother.smooth(&mut reset, &[false]), 0);
        let [reset] = &reset;
        assert_moments_close(reset, &previous, 0..PARAMETER_BANDS, "元数据改变");
    }

    /// 元数据判定的区间是闭区间，截到输入采样内（ADR-0017 第 3 条）。对象 0 在采样 6432 从左前跳到左后，在采样 1000
    /// 有一次不改变位置的更新；对象 1 的增益在采样 3000 一步变为 −6 dB。
    #[test]
    fn metadata_steadiness_covers_closed_spans_within_the_input() {
        use crate::scene::{Event, GainRamps, RoomPosition};
        let mut moving = front_object(-1.0);
        moving.position.events = vec![
            Event {
                sample: 1000,
                duration: 0,
                target: RoomPosition {
                    x: -1.0,
                    y: 1.0,
                    z: 0.0,
                },
            },
            Event {
                sample: 6432,
                duration: 0,
                target: RoomPosition {
                    x: -1.0,
                    y: 0.0,
                    z: 0.0,
                },
            },
        ];
        let mut quieter = front_object(1.0);
        quieter.gain_db.events.push(Event {
            sample: 3000,
            duration: 0,
            target: -6.0,
        });
        let schedule =
            ObjectSchedule::new(&[moving, quieter], GainRamps::Reject).expect("跳变合法");
        let steady = |first, last, input| metadata_steady(&schedule, first, last, input);
        assert!(steady(-5000, 2999, 20_000), "不改变位置的更新不算改变");
        assert!(!steady(2999, 3000, 20_000));
        assert!(steady(3000, 6431, 20_000));
        assert!(!steady(6431, 6432, 20_000));
        assert!(steady(6432, 30_000, 20_000));
        assert!(steady(3000, 30_000, 6432), "截到输入的末个采样 6431");
        assert!(!steady(3000, 30_000, 6433));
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
