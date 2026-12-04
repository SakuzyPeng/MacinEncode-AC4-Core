//! A-JOC 参数的 Huffman 编码（ADR-0007）。需要开启 `ajoc-tables`。
//!
//! 一组 `ajoc_huff_data` 编码一个上混对象在一个数据点上的一路矩阵系数：dry 系数对应一路下混信号，wet 系数对应
//! 一个去相关器，每个参数带一个量化索引（`TS103190-2:v1.3.1:6.2.5.5`）。解码端按伪代码 16 还原索引
//! （`TS103190-2:v1.3.1:5.7.3.2`）：
//!
//! - 频率差分：首带用 F0 码本编索引本身，其后各带用 DF 码本编该带与前一带之差对等级数取模的结果；
//! - 时间差分：各带用 DT 码本编该带与参考之差，码字序号为差值加上 `cb_off`（`TS103190-1:v1.4.1:4.3.10.8.3`）。
//!
//! 码本与参数带数映射由 `tools/gen_spec_tables.py --tables ajoc` 从本地 Part 2 规范文件生成。构建读取环境变量
//! `MACINENCODE_SPEC_TABLES` 所指目录下的 `ajoc_tables.rs`，其中按 `get_ajoc_hcb()` 的命名
//! （`TS103190-2:v1.3.1:6.3.6.5.2` 伪代码 27）定义 12 本码本，以及只在测试中编入的 `SOURCES`。
//! 同一文件还有 QMF 子带到参数带的映射（表 28）、细量化 dry 与 wet 值（表 30、32），去相关器的子带区域与系数
//! （TS 103 190-1 表 198–201），以及 M3 静态下混所用 TS 103 448 表 A.3 的 5.0 声像目标。
//!
//! M3 的写帧器缺省用细量化 dry：I 帧只用频率差分（ADR-0008 第 3 条），动态核心的依赖帧可按 ADR-0012 第 4 条对上一帧做
//! 时间差分。动态核心可按 ADR-0013 M8-1 改用粗量化，按 ADR-0015 M8-3 加入去相关器与 wet 矩阵。
#![cfg_attr(
    not(feature = "spec-tables"),
    expect(
        dead_code,
        reason = "只开 ajoc-tables 时不编入估计器与编码器：反量化、取级、子带映射和下混声像只由它们和测试使用，去相关器系数只由 wet 估计器使用"
    )
)]

use crate::bits::BitWriter;
use crate::error::{Error, Result};

/// 一本 A-JOC Huffman 码本（`TS103190-2:v1.3.1:A.1.1`）。
#[derive(Debug)]
pub(crate) struct AjocCodebook {
    /// `cb_off`：码字序号减去它得到差分值。
    pub(crate) offset: u8,
    /// 按码字序号排列的（码长, 码字）。
    pub(crate) codes: &'static [(u8, u32)],
}

include!(concat!(
    env!(
        "MACINENCODE_SPEC_TABLES",
        "the ajoc-tables feature needs MACINENCODE_SPEC_TABLES: run tools/gen_spec_tables.py --tables ajoc and set it to the output directory"
    ),
    "/ajoc_tables.rs"
));

/// 参数所属的矩阵，即 `ajoc_huff_data` 的 `data_type`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AjocMatrix {
    /// `mix_mtx_dry`：各路下混信号的直达系数。
    Dry,
    /// `mix_mtx_wet`：各去相关器输出的系数。
    Wet,
}

/// A-JOC 参数的量化方式 `ajoc_quant_select`：1 为粗量化，0 为细量化（`TS103190-2:v1.3.1:6.3.6.2.4` 表 79）。
/// dry 粗量化 51 级、细量化 101 级，wet 粗量化 21 级、细量化 41 级（`TS103190-2:v1.3.1:5.7.3.2` 伪代码 16）。
/// dry 粗量化第 q 级与细量化第 2q 级的反量化值相同（`TS103190-2:v1.3.1:5.7.3.3` 表 29、30），所以本 crate 的 dry 行
/// 始终以细量化索引表示，粗量化只取其中的偶数索引（ADR-0013 第 2 条）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AjocQuantization {
    /// `ajoc_quant_select = 1`。
    Coarse,
    /// `ajoc_quant_select = 0`。
    Fine,
}

impl AjocQuantization {
    /// `ajoc_quant_select` 的位值。
    #[must_use]
    pub const fn quant_select(self) -> bool {
        matches!(self, Self::Coarse)
    }
}

/// `diff_type`（`TS103190-2:v1.3.1:6.3.6.5.1` 表 81）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AjocDiffType {
    /// `diff_type = 0`：频率差分。
    Frequency,
    /// `diff_type = 1`：时间差分。
    Time,
}

/// 一组参数可用的差分方式，由调用方按所在数据点和 `ajoc_b_nodt` 决定（ADR-0007 第 3 条）。
#[derive(Debug, Clone, Copy)]
pub(crate) enum AjocDiffCoding<'a> {
    /// `b_dfonly`：第 0 个数据点且 `ajoc_b_nodt = 1`。不写 `diff_type`，只用频率差分。
    ImplicitFrequency,
    /// 写 `diff_type = 0`，只用频率差分。`ajoc_b_nodt = 1` 时其余数据点也按此写。
    Frequency,
    /// `ajoc_b_nodt = 0`：写 `diff_type`，在频率差分与相对 `reference` 的时间差分中取总码长较短者，
    /// 码长相同或任一时间差超出 DT 码本时取频率差分。`reference` 是解码端此时的
    /// `mtx_dry_q_prev` 或 `mtx_wet_q_prev`，索引按产生它的 `reference_quantization` 校验。
    Cheaper {
        reference: &'a [u8],
        reference_quantization: AjocQuantization,
    },
}

/// 细量化 dry 系数 0 的索引 `(nquant − 1) / 2`（`TS103190-2:v1.3.1:5.7.3.2` 伪代码 16、表 30）。
pub(crate) const FINE_DRY_ZERO: u8 = 50;

/// 细量化 wet 系数 0 的索引 `(nquant − 1) / 2`（`TS103190-2:v1.3.1:5.7.3.2` 伪代码 16、表 32）。
pub(crate) const FINE_WET_ZERO: u8 = 20;

/// 取表 30 中离 `value` 最近的细量化 dry 索引。超出两端的值取端点，恰好等距时取较小的索引（ADR-0008 第 6 条）。
/// 调用方须保证 `value` 是有限值。编码器经 [`nearest_dry_index`] 取级，此函数供不开 `spec-tables` 的测试核对取级规则。
#[cfg(test)]
pub(crate) fn nearest_fine_dry_index(value: f64) -> u8 {
    nearest_fine_index(&AJOC_DRY_FINE_LEVELS, value)
}

/// 在递增的细量化反量化值中取离 `value` 最近者的索引。超出两端的值取端点，恰好等距时取较小的索引。
fn nearest_fine_index(levels: &[f64], value: f64) -> u8 {
    debug_assert!(value.is_finite(), "系数应为有限值");
    let above = levels.partition_point(|&level| level < value);
    let index = match (
        above.checked_sub(1).and_then(|i| levels.get(i)),
        levels.get(above),
    ) {
        (Some(&lower), Some(&upper)) if upper - value < value - lower => above,
        (Some(_), _) => above.saturating_sub(1),
        (None, _) => 0,
    };
    u8::try_from(index).expect("表 30、32 不超过 101 个等级")
}

/// 按量化方式取离 `value` 最近的 dry 级，以细量化索引表示（ADR-0013 第 2 条）。细量化同
/// [`nearest_fine_dry_index`]；粗量化只在偶数索引中取最近者，超出两端的值取端点，恰好等距时取较小的索引。
/// 调用方须保证 `value` 是有限值。
#[cfg(feature = "spec-tables")]
pub(crate) fn nearest_dry_index(value: f64, quantization: AjocQuantization) -> u8 {
    nearest_index(&AJOC_DRY_FINE_LEVELS, value, quantization)
}

/// 按量化方式取离 `value` 最近的 wet 级，以细量化索引表示（ADR-0015 第 2 条）。规则同 [`nearest_dry_index`]，
/// 细量化取表 32 的 41 级，粗量化只取其中的偶数索引，即表 31 的 21 级。调用方须保证 `value` 是有限值。
#[cfg(feature = "spec-tables")]
pub(crate) fn nearest_wet_index(value: f64, quantization: AjocQuantization) -> u8 {
    nearest_index(&AJOC_WET_FINE_LEVELS, value, quantization)
}

/// [`nearest_dry_index`] 与 [`nearest_wet_index`] 共用的取级。
#[cfg(feature = "spec-tables")]
fn nearest_index(levels: &[f64], value: f64, quantization: AjocQuantization) -> u8 {
    let fine = nearest_fine_index(levels, value);
    if quantization == AjocQuantization::Fine || fine.is_multiple_of(2) {
        // 细量化最近级为偶数时，相邻两个偶数级都至少远 1.5 个细量化步长，它也是最近的粗量化级。
        return fine;
    }
    // 奇数级两侧都是偶数级。表 30、32 的两端 0 与 100、0 与 40 都是偶数，所以两侧都在表内。
    let lower = fine.checked_sub(1).expect("奇数索引不小于 1");
    let upper = fine.checked_add(1).expect("奇数索引小于末端");
    let level = |index: u8| {
        *levels
            .get(usize::from(index))
            .expect("末端之内的细量化索引")
    };
    if level(upper) - value < value - level(lower) {
        upper
    } else {
        lower
    }
}

/// 细量化 dry 索引的反量化值（表 30）。索引超出 0–100 时返回 `None`。
pub(crate) fn fine_dry_value(index: u8) -> Option<f64> {
    AJOC_DRY_FINE_LEVELS.get(usize::from(index)).copied()
}

/// 细量化 wet 索引的反量化值（表 32）。索引超出 0–40 时返回 `None`。
pub(crate) fn fine_wet_value(index: u8) -> Option<f64> {
    AJOC_WET_FINE_LEVELS.get(usize::from(index)).copied()
}

/// 以细量化索引表示的 dry 或 wet 级在 `quantization` 下写出的码值 `mtx_dry_q` 或 `mtx_wet_q`：细量化即索引本身，
/// 粗量化取一半。粗量化遇到奇数索引时返回 `None`（ADR-0013 第 2 条）。表 29 第 q 级与表 30 第 2q 级、表 31 第 q 级
/// 与表 32 第 2q 级的反量化值都相同。
pub(crate) fn coded_index(index: u8, quantization: AjocQuantization) -> Option<u8> {
    match quantization {
        AjocQuantization::Fine => Some(index),
        AjocQuantization::Coarse => index.is_multiple_of(2).then_some(index / 2),
    }
}

/// 量化等级数 `nquant`：dry 粗量化 51、细量化 101，wet 粗量化 21、细量化 41（`TS103190-2:v1.3.1:5.7.3.2` 伪代码 16）。
pub(crate) const fn ajoc_levels(matrix: AjocMatrix, quantization: AjocQuantization) -> u8 {
    match (matrix, quantization) {
        (AjocMatrix::Dry, AjocQuantization::Coarse) => 51,
        (AjocMatrix::Dry, AjocQuantization::Fine) => 101,
        (AjocMatrix::Wet, AjocQuantization::Coarse) => 21,
        (AjocMatrix::Wet, AjocQuantization::Fine) => 41,
    }
}

/// `get_ajoc_hcb()` 依次给出的 F0、DF、DT 码本（`TS103190-2:v1.3.1:6.3.6.5.2` 伪代码 27）。
fn codebooks(matrix: AjocMatrix, quantization: AjocQuantization) -> [&'static AjocCodebook; 3] {
    match (matrix, quantization) {
        (AjocMatrix::Dry, AjocQuantization::Coarse) => [
            &AJOC_HCB_DRY_COARSE_F0,
            &AJOC_HCB_DRY_COARSE_DF,
            &AJOC_HCB_DRY_COARSE_DT,
        ],
        (AjocMatrix::Dry, AjocQuantization::Fine) => [
            &AJOC_HCB_DRY_FINE_F0,
            &AJOC_HCB_DRY_FINE_DF,
            &AJOC_HCB_DRY_FINE_DT,
        ],
        (AjocMatrix::Wet, AjocQuantization::Coarse) => [
            &AJOC_HCB_WET_COARSE_F0,
            &AJOC_HCB_WET_COARSE_DF,
            &AJOC_HCB_WET_COARSE_DT,
        ],
        (AjocMatrix::Wet, AjocQuantization::Fine) => [
            &AJOC_HCB_WET_FINE_F0,
            &AJOC_HCB_WET_FINE_DF,
            &AJOC_HCB_WET_FINE_DT,
        ],
    }
}

/// 写出一组 `ajoc_huff_data`，返回实际采用的差分方式。
///
/// `values` 是各参数带的量化索引 `mtx_dry_q` 或 `mtx_wet_q`，个数即该对象的 `ajoc_num_bands`。
/// 解码端按伪代码 16 从写出的码字还原出的正是 `values`。
///
/// # Errors
///
/// - 参数带数不是 [`AJOC_NUM_BANDS`] 之一：[`Error::UnsupportedAjocBandCount`]。
/// - 索引或参考超出各自量化方式的 [`ajoc_levels`]：[`Error::AjocIndexOutOfRange`]。
/// - 参考的带数与 `values` 不同：[`Error::AjocReferenceMismatch`]。
/// - 写入超过 `w` 的上限：[`Error::CapacityExceeded`]。此时 `w` 中可能已有本组的部分码字。
///
/// 前三种错误在写入任何位之前返回。
pub(crate) fn write_ajoc_huff_data(
    w: &mut BitWriter,
    matrix: AjocMatrix,
    quantization: AjocQuantization,
    values: &[u8],
    coding: AjocDiffCoding<'_>,
) -> Result<AjocDiffType> {
    let (diff_type, codes) = plan_huff_data(matrix, quantization, values, coding)?;
    if !matches!(coding, AjocDiffCoding::ImplicitFrequency) {
        w.write_bool(diff_type == AjocDiffType::Time)?; // diff_type
    }
    for (length, code) in codes {
        w.write_bits(u64::from(code), u32::from(length))?; // ajoc_hcw
    }
    Ok(diff_type)
}

/// [`write_ajoc_huff_data`] 会写出的位数，含写出时的 `diff_type`。编码记录据此计 dry 位数（ADR-0012 第 6 条），
/// 写帧器据此比较各候选带数（ADR-0016 第 2 条）。
///
/// # Errors
///
/// 同 [`write_ajoc_huff_data`] 的前三种错误。
pub(crate) fn huff_data_bits(
    matrix: AjocMatrix,
    quantization: AjocQuantization,
    values: &[u8],
    coding: AjocDiffCoding<'_>,
) -> Result<usize> {
    let (_, codes) = plan_huff_data(matrix, quantization, values, coding)?;
    let flag = usize::from(!matches!(coding, AjocDiffCoding::ImplicitFrequency));
    Ok(total_length(&codes).saturating_add(flag))
}

/// 核对一组参数并选出差分方式与码字，写入和计位共用（ADR-0007 第 2、3 条）。
fn plan_huff_data(
    matrix: AjocMatrix,
    quantization: AjocQuantization,
    values: &[u8],
    coding: AjocDiffCoding<'_>,
) -> Result<(AjocDiffType, Vec<(u8, u32)>)> {
    if !AJOC_NUM_BANDS.contains(&values.len()) {
        return Err(Error::UnsupportedAjocBandCount {
            bands: values.len(),
        });
    }
    let levels = ajoc_levels(matrix, quantization);
    check_indices(values, levels)?;
    let [f0, df, dt] = codebooks(matrix, quantization);
    let frequency = frequency_codes(values, levels, f0, df);
    Ok(match coding {
        AjocDiffCoding::ImplicitFrequency | AjocDiffCoding::Frequency => {
            (AjocDiffType::Frequency, frequency)
        }
        AjocDiffCoding::Cheaper {
            reference,
            reference_quantization,
        } => {
            if reference.len() != values.len() {
                return Err(Error::AjocReferenceMismatch {
                    bands: values.len(),
                    reference_bands: reference.len(),
                });
            }
            check_indices(reference, ajoc_levels(matrix, reference_quantization))?;
            if let Some(time) = time_codes(values, reference, dt)
                && total_length(&time) < total_length(&frequency)
            {
                (AjocDiffType::Time, time)
            } else {
                (AjocDiffType::Frequency, frequency)
            }
        }
    })
}

/// 一组参数只用频率差分时的码字总位数，不含 `diff_type`。ADR-0012 第 3 条据此比较稀疏矩阵的写法，
/// 编码记录也按它计 dry 位数。
///
/// # Errors
///
/// 同 [`write_ajoc_huff_data`] 的前两种错误。
pub(crate) fn frequency_bits(
    matrix: AjocMatrix,
    quantization: AjocQuantization,
    values: &[u8],
) -> Result<usize> {
    if !AJOC_NUM_BANDS.contains(&values.len()) {
        return Err(Error::UnsupportedAjocBandCount {
            bands: values.len(),
        });
    }
    let levels = ajoc_levels(matrix, quantization);
    check_indices(values, levels)?;
    let [f0, df, _] = codebooks(matrix, quantization);
    Ok(total_length(&frequency_codes(values, levels, f0, df)))
}

/// 每个索引都须小于等级数。
fn check_indices(indices: &[u8], levels: u8) -> Result<()> {
    match indices
        .iter()
        .enumerate()
        .find(|&(_, &index)| index >= levels)
    {
        Some((band, &index)) => Err(Error::AjocIndexOutOfRange {
            band,
            index,
            levels,
        }),
        None => Ok(()),
    }
}

/// 频率差分的码字：首带取 F0 码本的第 `values[0]` 项，其余各带取 DF 码本的第 `(v[b] − v[b − 1]) mod nquant` 项。
fn frequency_codes(
    values: &[u8],
    levels: u8,
    f0: &AjocCodebook,
    df: &AjocCodebook,
) -> Vec<(u8, u32)> {
    let mut previous = None;
    values
        .iter()
        .map(|&value| {
            let code = match previous {
                None => lookup(f0, usize::from(value)),
                Some(earlier) => {
                    // 两个索引都小于 levels，value + levels − earlier 落在 [1, 2 × levels − 1]，取模后在 [0, levels)。
                    let wrapped = u16::from(value)
                        .saturating_add(u16::from(levels))
                        .saturating_sub(u16::from(earlier))
                        .checked_rem(u16::from(levels))
                        .expect("等级数非零");
                    lookup(df, usize::from(wrapped))
                }
            };
            previous = Some(value);
            code
        })
        .collect()
}

/// 取当前 DT 码本的第 `v[b] − reference[b] + cb_off` 项。任一带的差值不可表示时，整组改用频率差分。
fn time_codes(values: &[u8], reference: &[u8], dt: &AjocCodebook) -> Option<Vec<(u8, u32)>> {
    values
        .iter()
        .zip(reference)
        .map(|(&value, &earlier)| {
            let index = usize::from(value)
                .checked_add(usize::from(dt.offset))?
                .checked_sub(usize::from(earlier))?;
            dt.codes.get(index).copied()
        })
        .collect()
}

/// 码本第 `index` 项。生成脚本已核对码本长度与等级数的关系，越界说明调用方未先核对索引。
fn lookup(book: &AjocCodebook, index: usize) -> (u8, u32) {
    *book
        .codes
        .get(index)
        .expect("索引已按等级数核对，码本长度由生成脚本核对")
}

fn total_length(codes: &[(u8, u32)]) -> usize {
    codes
        .iter()
        .map(|&(length, _)| usize::from(length))
        .fold(0, usize::saturating_add)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MATRICES: [(AjocMatrix, AjocQuantization); 4] = [
        (AjocMatrix::Dry, AjocQuantization::Coarse),
        (AjocMatrix::Dry, AjocQuantization::Fine),
        (AjocMatrix::Wet, AjocQuantization::Coarse),
        (AjocMatrix::Wet, AjocQuantization::Fine),
    ];

    /// 编进来的码表出自当前 MANIFEST 所列的文件：每个来源的标识和 SHA-256 出现在同一个条目里。
    #[test]
    fn tables_come_from_the_current_manifest() {
        let manifest = include_str!("../../../spec/MANIFEST.json");
        for (id, sha256) in SOURCES {
            let entry = manifest
                .split('{')
                .find(|entry| entry.contains(&format!("\"id\": \"{id}\"")))
                .expect("MANIFEST 应列出该来源");
            assert!(
                entry.contains(&format!("\"sha256\": \"{sha256}\"")),
                "{id} 的码表不是由当前 MANIFEST 中的文件生成的"
            );
        }
    }

    /// 表 28 的每一列把 64 个子带按顺序分成相邻的参数带，带数与表 78 一致。
    #[test]
    fn parameter_bands_split_the_subbands_in_order() {
        for (column, &bands) in AJOC_SUBBAND_BANDS.iter().zip(&AJOC_NUM_BANDS) {
            assert_eq!(column.first(), Some(&0));
            assert_eq!(
                column.last().map(|&band| usize::from(band)),
                bands.checked_sub(1)
            );
            for pair in column.windows(2) {
                let [lower, upper] = pair else {
                    panic!("windows(2) 每次给出两项")
                };
                assert!(
                    matches!(upper.checked_sub(*lower), Some(0 | 1)),
                    "{column:?}"
                );
            }
        }
    }

    /// 表 29 粗量化第 q 级与表 30 细量化第 2q 级的反量化值相同，dry 行因此可统一用细量化索引表示；奇数细量化索引
    /// 没有对应的粗量化码值（ADR-0013 第 2 条）。生成脚本已按 (q − 25) × 205/1024 核对表 29 的印刷值。
    #[test]
    fn coarse_dry_levels_are_the_even_fine_levels() {
        let coarse = AjocQuantization::Coarse;
        assert_eq!(
            AJOC_DRY_COARSE_LEVELS.len(),
            usize::from(ajoc_levels(AjocMatrix::Dry, coarse))
        );
        for (q, &level) in (0_u8..).zip(&AJOC_DRY_COARSE_LEVELS) {
            let fine = q.checked_mul(2).expect("不超过 100");
            assert_eq!(fine_dry_value(fine), Some(level));
            assert_eq!(coded_index(fine, coarse), Some(q));
            assert_eq!(coded_index(fine, AjocQuantization::Fine), Some(fine));
            if let Some(odd) = fine.checked_add(1).filter(|&odd| odd <= 100) {
                assert_eq!(coded_index(odd, coarse), None);
                assert_eq!(coded_index(odd, AjocQuantization::Fine), Some(odd));
            }
        }
        assert_eq!(coded_index(FINE_DRY_ZERO, coarse), Some(25));
        assert!(AjocQuantization::Coarse.quant_select());
        assert!(!AjocQuantization::Fine.quant_select());
    }

    /// 粗量化取级与逐级扫描表 29 的结果相同：最近级，恰好等距取较小的索引，两端之外取端点。细量化不变。
    #[cfg(feature = "spec-tables")]
    #[test]
    fn coarse_rounding_picks_the_nearest_table_29_level() {
        let scan = |value: f64| {
            let mut best = 0_u8;
            let mut least = f64::INFINITY;
            for (q, &level) in (0_u8..).zip(&AJOC_DRY_COARSE_LEVELS) {
                let distance = (level - value).abs();
                if distance < least {
                    least = distance;
                    best = q;
                }
            }
            best.checked_mul(2).expect("不超过 100")
        };
        let step = 205.0 / 2048.0;
        let mut values: Vec<f64> = AJOC_DRY_FINE_LEVELS.to_vec();
        // 相邻细量化级的中点、偏离中点一点点的值、两端之外的值和一组不规则的值。
        values.extend(AJOC_DRY_FINE_LEVELS.windows(2).flat_map(|pair| {
            let &[lower, upper] = pair else {
                unreachable!("windows(2) 每次给出两项");
            };
            let middle = (lower + upper) / 2.0;
            [middle, middle - 1e-9, middle + 1e-9]
        }));
        values.extend([-9.0, -5.1, 5.1, 9.0, 0.03, -0.17, 1.234_567, -3.3]);
        values.extend((0..200).map(|i| f64::from(i) * 0.0511 - 5.2));
        for value in values {
            assert_eq!(
                nearest_dry_index(value, AjocQuantization::Coarse),
                scan(value),
                "{value}"
            );
            assert_eq!(
                nearest_dry_index(value, AjocQuantization::Fine),
                nearest_fine_dry_index(value),
                "{value}"
            );
        }
        // 细量化第 51 级恰在粗量化第 25、26 级之间，取较小者即细量化索引 50；稍大一点取 52。
        let middle = fine_dry_value(51).expect("表 30");
        assert_eq!(nearest_dry_index(middle, AjocQuantization::Coarse), 50);
        assert_eq!(
            nearest_dry_index(middle + step / 4.0, AjocQuantization::Coarse),
            52
        );
    }

    /// 表 30 是以 0 为中心的均匀量化，生成脚本已核对印刷值并给出精确的 (q − 50) × 205/2048。
    #[test]
    fn fine_dry_levels_are_uniform_around_zero() {
        let levels = AJOC_DRY_FINE_LEVELS;
        assert_eq!(
            levels.len(),
            usize::from(ajoc_levels(AjocMatrix::Dry, AjocQuantization::Fine))
        );
        assert_eq!(fine_dry_value(FINE_DRY_ZERO), Some(0.0));
        for (q, &level) in (-50_i32..=50).zip(&levels) {
            assert_eq!(level, f64::from(q) * 205.0 / 2048.0);
        }
    }

    /// 表 32 与表 30 同步长：(q − 20) × 205/2048，两端为 ±2.001953125。表 31 的第 q 级与表 32 的第 2q 级相同，
    /// wet 行因此也统一用细量化索引表示（ADR-0015 第 2 条）。
    #[test]
    fn wet_levels_share_the_dry_step_and_coarse_takes_the_even_ones() {
        assert_eq!(
            AJOC_WET_FINE_LEVELS.len(),
            usize::from(ajoc_levels(AjocMatrix::Wet, AjocQuantization::Fine))
        );
        assert_eq!(fine_wet_value(FINE_WET_ZERO), Some(0.0));
        for (q, &level) in (-20_i32..=20).zip(&AJOC_WET_FINE_LEVELS) {
            assert_eq!(level, f64::from(q) * 205.0 / 2048.0);
        }
        assert_eq!(fine_wet_value(41), None);
        let coarse = AjocQuantization::Coarse;
        assert_eq!(
            AJOC_WET_COARSE_LEVELS.len(),
            usize::from(ajoc_levels(AjocMatrix::Wet, coarse))
        );
        for (q, &level) in (0_u8..).zip(&AJOC_WET_COARSE_LEVELS) {
            let fine = q.checked_mul(2).expect("不超过 40");
            assert_eq!(fine_wet_value(fine), Some(level));
            assert_eq!(coded_index(fine, coarse), Some(q));
        }
        assert_eq!(coded_index(FINE_WET_ZERO, coarse), Some(10));
    }

    /// wet 取级与逐级扫描表 31、32 的结果相同：最近级，恰好等距取较小的索引，两端之外取端点。
    #[cfg(feature = "spec-tables")]
    #[test]
    fn wet_rounding_picks_the_nearest_table_31_or_32_level() {
        let scan = |value: f64, levels: &[f64], scale: u8| {
            let mut best = 0_u8;
            let mut least = f64::INFINITY;
            for (q, &level) in (0_u8..).zip(levels) {
                let distance = (level - value).abs();
                if distance < least {
                    least = distance;
                    best = q;
                }
            }
            best.checked_mul(scale).expect("不超过 40")
        };
        let mut values: Vec<f64> = AJOC_WET_FINE_LEVELS.to_vec();
        values.extend(AJOC_WET_FINE_LEVELS.windows(2).flat_map(|pair| {
            let &[lower, upper] = pair else {
                unreachable!("windows(2) 每次给出两项");
            };
            let middle = (lower + upper) / 2.0;
            [middle, middle - 1e-9, middle + 1e-9]
        }));
        values.extend([-9.0, -2.1, 2.1, 9.0, 0.03, -0.17, 1.234_567]);
        values.extend((0..90).map(|i| f64::from(i) * 0.0511 - 2.3));
        for value in values {
            assert_eq!(
                nearest_wet_index(value, AjocQuantization::Fine),
                scan(value, &AJOC_WET_FINE_LEVELS, 1),
                "{value}"
            );
            assert_eq!(
                nearest_wet_index(value, AjocQuantization::Coarse),
                scan(value, &AJOC_WET_COARSE_LEVELS, 2),
                "{value}"
            );
        }
        assert_eq!(nearest_wet_index(1.0, AjocQuantization::Fine), 30);
        assert_eq!(nearest_wet_index(-10.0, AjocQuantization::Coarse), 0);
        assert_eq!(nearest_wet_index(10.0, AjocQuantization::Coarse), 40);
    }

    /// 表 A.3 的 5.0 目标都在 Z = 0 的平面上，静态下混的 Z 增益因此恒为 1（`TS103448:v1.1.1:5.2.2.3` 伪代码 4）。
    /// 前排三只、后排两只扬声器，各排按 X 从左到右；声道顺序与核心相同，左右两侧对称。
    #[test]
    fn panner_targets_are_a_planar_two_row_layout() {
        let [left, right, centre, left_surround, right_surround] = PANNER_TARGETS_5_0;
        assert!(
            PANNER_TARGETS_5_0
                .iter()
                .all(|&[x, y, z]| z == 0.0 && (0.0..=1.0).contains(&x) && (0.0..=1.0).contains(&y))
        );
        let front = [left, centre, right];
        let back = [left_surround, right_surround];
        assert!(front.iter().all(|target| target.get(1) == left.get(1)));
        assert!(
            back.iter()
                .all(|target| target.get(1) == left_surround.get(1))
        );
        assert!(left.get(1) < left_surround.get(1));
        assert!(left.first() < centre.first() && centre.first() < right.first());
        for (one, other) in [(left, right), (left_surround, right_surround)] {
            assert_eq!(one.first().map(|x| 1.0 - x), other.first().copied());
        }
    }

    #[test]
    fn nearest_index_rounds_ties_down_and_clips_at_both_ends() {
        let level = |index| fine_dry_value(index).expect("索引在表内");
        assert_eq!(nearest_fine_dry_index(0.0), FINE_DRY_ZERO);
        // 单位系数取 60（1.0009766）；1/1.001 仍更接近 60 而不是 59。
        assert_eq!(nearest_fine_dry_index(1.0), 60);
        assert_eq!(nearest_fine_dry_index(1.0 / 1.001), 60);
        let midpoint = (level(59) + level(60)) / 2.0;
        assert_eq!(nearest_fine_dry_index(midpoint), 59);
        assert_eq!(nearest_fine_dry_index(midpoint + 1e-9), 60);
        assert_eq!(nearest_fine_dry_index(-midpoint), 40);
        assert_eq!(nearest_fine_dry_index(10.0), 100);
        assert_eq!(nearest_fine_dry_index(-10.0), 0);
        assert_eq!(fine_dry_value(101), None);
    }

    #[test]
    fn codebook_sizes_follow_the_quantization_levels() {
        for (matrix, quantization) in MATRICES {
            let levels = usize::from(ajoc_levels(matrix, quantization));
            let [f0, df, dt] = codebooks(matrix, quantization);
            assert_eq!((f0.codes.len(), f0.offset), (levels, 0));
            assert_eq!((df.codes.len(), df.offset), (levels, 0));
            let time_entries = levels.checked_mul(2).and_then(|n| n.checked_sub(1));
            assert_eq!(dt.codes.len(), time_entries.expect("不溢出"));
            assert_eq!(usize::from(dt.offset), levels.saturating_sub(1));
        }
    }

    #[test]
    fn every_codebook_is_a_complete_prefix_code() {
        for (matrix, quantization) in MATRICES {
            for book in codebooks(matrix, quantization) {
                // Kraft 和恰为 1：码字长度不超过 32，按 2^32 为单位求和。
                let kraft = book.codes.iter().fold(0_u64, |sum, &(length, code)| {
                    assert!((1..=32).contains(&length));
                    assert_eq!(u64::from(code).checked_shr(u32::from(length)), Some(0));
                    let unit = 1_u64
                        .checked_shl(32_u32.saturating_sub(u32::from(length)))
                        .expect("移位量小于 64");
                    sum.checked_add(unit).expect("不溢出")
                });
                assert_eq!(Some(kraft), 1_u64.checked_shl(32));
                for (index, &(length, code)) in book.codes.iter().enumerate() {
                    for &(other_length, other_code) in
                        book.codes.iter().skip(index.saturating_add(1))
                    {
                        let (short, long) = if length <= other_length {
                            ((length, code), (other_length, other_code))
                        } else {
                            ((other_length, other_code), (length, code))
                        };
                        let shift = u32::from(long.0.saturating_sub(short.0));
                        assert_ne!(long.1.checked_shr(shift), Some(short.1), "前缀冲突");
                    }
                }
            }
        }
    }

    /// 按 `TS103190-2:v1.3.1:6.2.5.5` 的语法逐位读码字。与写入共用码表，只作结构往返。
    struct Reader<'a> {
        bits: &'a str,
    }

    impl Reader<'_> {
        fn bit(&mut self) -> bool {
            let (head, tail) = self.bits.split_at(1);
            self.bits = tail;
            head == "1"
        }

        /// `huff_decode()`：返回码字在码本中的序号。
        fn codeword(&mut self, book: &AjocCodebook) -> usize {
            for length in 1..=32_usize {
                let Some(head) = self.bits.get(..length) else {
                    break;
                };
                let value = u32::from_str_radix(head, 2).expect("只含 0 和 1");
                if let Some(index) = book
                    .codes
                    .iter()
                    .position(|&(l, code)| usize::from(l) == length && code == value)
                {
                    self.bits = self.bits.get(length..).expect("长度在范围内");
                    return index;
                }
            }
            panic!("剩余的位不以任何码字开头：{}", self.bits);
        }
    }

    /// 读回一组参数并按伪代码 16 还原量化索引（`TS103190-2:v1.3.1:5.7.3.2`）。
    fn decode(
        bits: &str,
        matrix: AjocMatrix,
        quantization: AjocQuantization,
        bands: usize,
        implicit: bool,
        reference: Option<&[u8]>,
    ) -> (AjocDiffType, Vec<u8>) {
        let mut reader = Reader { bits };
        let diff_type = if !implicit && reader.bit() {
            AjocDiffType::Time
        } else {
            AjocDiffType::Frequency
        };
        let [f0, df, dt] = codebooks(matrix, quantization);
        let levels = usize::from(ajoc_levels(matrix, quantization));
        let mut values = Vec::with_capacity(bands);
        match diff_type {
            AjocDiffType::Frequency => {
                // huff_decode_diff() 返回序号减 cb_off，F0 与 DF 的 cb_off 都为 0。
                let mut current = reader.codeword(f0);
                values.push(current);
                for _ in 1..bands {
                    current = current
                        .checked_add(reader.codeword(df))
                        .and_then(|sum| sum.checked_rem(levels))
                        .expect("不溢出");
                    values.push(current);
                }
            }
            AjocDiffType::Time => {
                for &earlier in reference.expect("时间差分须有参考") {
                    let value = usize::from(earlier)
                        .checked_add(reader.codeword(dt))
                        .and_then(|sum| sum.checked_sub(usize::from(dt.offset)))
                        .expect("还原的索引不为负");
                    assert!(value < levels, "还原的索引超出等级数");
                    values.push(value);
                }
            }
        }
        assert!(reader.bits.is_empty(), "多余的位：{}", reader.bits);
        let values = values
            .into_iter()
            .map(|v| u8::try_from(v).expect("小于 256"));
        (diff_type, values.collect())
    }

    fn encode(
        matrix: AjocMatrix,
        quantization: AjocQuantization,
        values: &[u8],
        coding: AjocDiffCoding<'_>,
    ) -> (AjocDiffType, String) {
        let mut w = BitWriter::new(1024).expect("上限合法");
        let diff_type =
            write_ajoc_huff_data(&mut w, matrix, quantization, values, coding).expect("应能编码");
        (diff_type, w.bit_string())
    }

    /// `(start + step × i) mod levels`，i = 0..bands。
    fn ramp(bands: usize, step: usize, start: usize, levels: u8) -> Vec<u8> {
        (0..bands)
            .map(|i| {
                let value = i
                    .checked_mul(step)
                    .and_then(|v| v.checked_add(start))
                    .and_then(|v| v.checked_rem(usize::from(levels)))
                    .expect("不溢出");
                u8::try_from(value).expect("小于 256")
            })
            .collect()
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Mode {
        Implicit,
        Frequency,
        Cheaper,
    }

    /// 与测试外原型相同的用例，依次为 implicit、explicit、wrap、near、far、extremes、tie。
    fn cases(levels: u8, tie: (u8, u8)) -> Vec<(&'static str, Vec<u8>, Mode, Vec<u8>)> {
        let top = levels.saturating_sub(1);
        let near = ramp(15, 5, 1, levels);
        let near_reference = near
            .iter()
            .enumerate()
            .map(|(i, &v)| match i.checked_rem(3) {
                Some(0) => v.saturating_sub(1),
                Some(2) => v.saturating_add(1).min(top),
                _ => v,
            })
            .collect();
        let far = ramp(9, 11, 2, levels);
        let far_reference = far.iter().map(|&v| top.saturating_sub(v)).collect();
        let mut extremes = ramp(23, 13, 5, levels);
        let mut extremes_reference = extremes.clone();
        if let ([first, second, ..], [first_ref, second_ref, ..]) =
            (extremes.as_mut_slice(), extremes_reference.as_mut_slice())
        {
            (*first, *second, *first_ref, *second_ref) = (0, top, top, 0);
        }
        vec![
            (
                "implicit",
                ramp(23, 7, 3, levels),
                Mode::Implicit,
                Vec::new(),
            ),
            ("explicit", vec![top], Mode::Frequency, Vec::new()),
            ("wrap", vec![top, 0, top], Mode::Implicit, Vec::new()),
            ("near", near, Mode::Cheaper, near_reference),
            ("far", far, Mode::Cheaper, far_reference),
            ("extremes", extremes, Mode::Cheaper, extremes_reference),
            ("tie", vec![tie.0], Mode::Cheaper, vec![tie.1]),
        ]
    }

    /// 一个用例的差分方式与位长。
    type Outcome = (AjocDiffType, usize);

    /// 测试外原型 `tools/check_ajoc_huffman.py` 给出的结果。原型只按 `TS103190-2:v1.3.1:6.2.5.5`、伪代码 16、27
    /// 与附件 C 文件编写。
    /// 依次为矩阵与量化方式的标签、单带码长相同的 (值, 参考)，以及各用例的差分方式与位长。
    const EXPECTED: [(&str, (u8, u8), [Outcome; 7]); 4] = {
        use AjocDiffType::{Frequency as F, Time as T};
        [
            (
                "DRY-COARSE",
                (0, 19),
                [
                    (F, 237),
                    (F, 17),
                    (F, 21),
                    (T, 31),
                    (F, 123),
                    (T, 76),
                    (F, 18),
                ],
            ),
            (
                "DRY-FINE",
                (0, 42),
                [
                    (F, 194),
                    (F, 18),
                    (F, 23),
                    (T, 36),
                    (F, 102),
                    (T, 78),
                    (F, 19),
                ],
            ),
            (
                "WET-COARSE",
                (3, 9),
                [
                    (F, 232),
                    (F, 12),
                    (F, 17),
                    (T, 29),
                    (F, 111),
                    (T, 60),
                    (F, 13),
                ],
            ),
            (
                "WET-FINE",
                (1, 24),
                [
                    (F, 171),
                    (F, 13),
                    (F, 19),
                    (T, 36),
                    (F, 89),
                    (T, 73),
                    (F, 20),
                ],
            ),
        ]
    };

    /// 全部用例按顺序写成 `标签-用例:位串\n` 相接后的 SHA-256，出自同一原型。
    const EXPECTED_SHA256: &str =
        "afdf18240a4a2a0a73b3d164864bb77714e85ef1f67e4b192fa09dbbec92072b";

    #[test]
    fn output_matches_the_independent_prototype_and_round_trips() {
        use sha2::{Digest, Sha256};
        let mut hasher = Sha256::new();
        for ((matrix, quantization), (label, tie, expected)) in MATRICES.into_iter().zip(EXPECTED) {
            let levels = ajoc_levels(matrix, quantization);
            // 单带用例的频率码长与时间码长相同，择优时取频率差分。
            let [f0, _, dt] = codebooks(matrix, quantization);
            let tie_index = usize::from(tie.0)
                .checked_add(usize::from(dt.offset))
                .and_then(|i| i.checked_sub(usize::from(tie.1)));
            assert_eq!(
                f0.codes.get(usize::from(tie.0)).map(|c| c.0),
                tie_index.and_then(|i| dt.codes.get(i)).map(|c| c.0),
                "{label} 的单带用例应等长"
            );
            for ((name, values, mode, reference), (diff_type, bit_len)) in
                cases(levels, tie).into_iter().zip(expected)
            {
                let coding = match mode {
                    Mode::Implicit => AjocDiffCoding::ImplicitFrequency,
                    Mode::Frequency => AjocDiffCoding::Frequency,
                    Mode::Cheaper => AjocDiffCoding::Cheaper {
                        reference: &reference,
                        reference_quantization: quantization,
                    },
                };
                let (chosen, bits) = encode(matrix, quantization, &values, coding);
                assert_eq!((chosen, bits.len()), (diff_type, bit_len), "{label}-{name}");
                let reference = (mode == Mode::Cheaper).then_some(reference.as_slice());
                let decoded = decode(
                    &bits,
                    matrix,
                    quantization,
                    values.len(),
                    mode == Mode::Implicit,
                    reference,
                );
                assert_eq!(decoded, (chosen, values), "{label}-{name}");
                hasher.update(format!("{label}-{name}:{bits}\n"));
            }
        }
        assert_eq!(format!("{:x}", hasher.finalize()), EXPECTED_SHA256);
    }

    #[test]
    fn the_explicit_form_adds_only_the_diff_type_bit() {
        for (matrix, quantization) in MATRICES {
            let values = ramp(12, 3, 4, ajoc_levels(matrix, quantization));
            let (_, implicit) = encode(
                matrix,
                quantization,
                &values,
                AjocDiffCoding::ImplicitFrequency,
            );
            let (_, explicit) = encode(matrix, quantization, &values, AjocDiffCoding::Frequency);
            assert_eq!(explicit, format!("0{implicit}"));
            // 参考与待编码值相同时，择优的结果仍能读回同一组索引。
            let coding = AjocDiffCoding::Cheaper {
                reference: &values,
                reference_quantization: quantization,
            };
            let (chosen, bits) = encode(matrix, quantization, &values, coding);
            let decoded = decode(&bits, matrix, quantization, 12, false, Some(&values));
            assert_eq!(decoded, (chosen, values));
        }
    }

    #[test]
    fn fine_reference_can_use_the_current_coarse_time_codebook() {
        let coding = AjocDiffCoding::Cheaper {
            reference: &[51],
            reference_quantization: AjocQuantization::Fine,
        };
        let (matrix, quantization) = (AjocMatrix::Dry, AjocQuantization::Coarse);
        let (chosen, bits) = encode(matrix, quantization, &[50], coding);
        // DRP 复测的依赖帧，diff_type 加 3 位 DT 码字；同一索引的显式频率写法共 17 位。
        assert_eq!((chosen, bits.as_str()), (AjocDiffType::Time, "1100"));
        assert_eq!(
            decode(&bits, matrix, quantization, 1, false, Some(&[51])),
            (AjocDiffType::Time, vec![50])
        );
    }

    #[test]
    fn an_unrepresentable_time_delta_uses_frequency_for_the_whole_group() {
        for matrix in [AjocMatrix::Dry, AjocMatrix::Wet] {
            let coarse = AjocQuantization::Coarse;
            let top = ajoc_levels(matrix, coarse).saturating_sub(1);
            let values = [top, 0, top];
            // 第二带的差值刚好低于 DT 的下界，其余两带均可表示。
            let reference = [top, top.saturating_add(1), top];
            let coding = AjocDiffCoding::Cheaper {
                reference: &reference,
                reference_quantization: AjocQuantization::Fine,
            };
            assert_eq!(
                encode(matrix, coarse, &values, coding),
                encode(matrix, coarse, &values, AjocDiffCoding::Frequency),
            );
        }
    }

    #[test]
    fn inputs_are_checked_before_anything_is_written() {
        let (matrix, quantization) = (AjocMatrix::Dry, AjocQuantization::Coarse);
        let mut w = BitWriter::new(64).expect("上限合法");
        let mut write = |values: &[u8], coding| {
            write_ajoc_huff_data(&mut w, matrix, quantization, values, coding)
        };
        for bands in [0, 2, 4, 24] {
            assert_eq!(
                write(&vec![0; bands], AjocDiffCoding::Frequency),
                Err(Error::UnsupportedAjocBandCount { bands })
            );
        }
        assert_eq!(
            write(&[0, 51, 0], AjocDiffCoding::ImplicitFrequency),
            Err(Error::AjocIndexOutOfRange {
                band: 1,
                index: 51,
                levels: 51
            })
        );
        assert_eq!(
            write(
                &[0, 0, 0],
                AjocDiffCoding::Cheaper {
                    reference: &[0; 5],
                    reference_quantization: quantization,
                }
            ),
            Err(Error::AjocReferenceMismatch {
                bands: 3,
                reference_bands: 5
            })
        );
        assert_eq!(
            write(
                &[0, 0, 0],
                AjocDiffCoding::Cheaper {
                    reference: &[0, 0, 60],
                    reference_quantization: quantization,
                }
            ),
            Err(Error::AjocIndexOutOfRange {
                band: 2,
                index: 60,
                levels: 51
            })
        );
        assert_eq!(w.bit_len(), 0);
        // 当前是细量化时，也要拒绝超过前帧粗量化范围的参考。
        assert_eq!(
            write_ajoc_huff_data(
                &mut w,
                matrix,
                AjocQuantization::Fine,
                &[50],
                AjocDiffCoding::Cheaper {
                    reference: &[51],
                    reference_quantization: AjocQuantization::Coarse,
                }
            ),
            Err(Error::AjocIndexOutOfRange {
                band: 0,
                index: 51,
                levels: 51
            })
        );
        assert_eq!(w.bit_len(), 0);
        // wet 粗量化只有 21 级，同一索引对 dry 合法、对 wet 越界。
        let mut wet = BitWriter::new(64).expect("上限合法");
        assert_eq!(
            write_ajoc_huff_data(
                &mut wet,
                AjocMatrix::Wet,
                AjocQuantization::Coarse,
                &[21],
                AjocDiffCoding::Frequency
            ),
            Err(Error::AjocIndexOutOfRange {
                band: 0,
                index: 21,
                levels: 21
            })
        );
    }

    #[test]
    fn capacity_is_enforced() {
        let mut w = BitWriter::new(1).expect("上限合法");
        let values = ramp(23, 7, 3, 51);
        assert!(matches!(
            write_ajoc_huff_data(
                &mut w,
                AjocMatrix::Dry,
                AjocQuantization::Coarse,
                &values,
                AjocDiffCoding::ImplicitFrequency
            ),
            Err(Error::CapacityExceeded { .. })
        ));
    }
}
