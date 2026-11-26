//! ASF 长帧编码用的规范码表（ADR-0003 第 10 条）。
//!
//! 码表由 `tools/gen_spec_tables.py` 从本地规范文件生成，不提交。开启 `spec-tables` feature 时，构建读取
//! 环境变量 `MACINENCODE_SPEC_TABLES` 所指目录下的 `asf_tables.rs`，其中定义：
//!
//! - `NUM_SFB`、`SFB_OFFSETS`：48 kHz、2048 点变换的频带数和频带偏移（`TS103190-1:v1.4.1` 表 B.1、B.4）；
//! - `SCALEFAC_CODES`：比例因子码本 `ASF_HCB_SCALEFAC`（表 A.1）；
//! - `SPECTRUM_CODEBOOKS`：频谱码本 1–11（表 A.2–A.12、A.14、A.15）；
//! - `QWIN`：局部细化回放用的 QMF 窗（表 D.3）；
//! - `SOURCES`：生成所用规范文件的 SHA-256，只在测试中编入。
//!
//! 生成脚本已核对码表的完整性和一致性。这里的测试再核对一遍编进来的表，并确认它们出自当前的 MANIFEST。

/// 一个 ASF 频谱码本（`TS103190-1:v1.4.1:5.1.2.2`）。
#[derive(Debug)]
pub(crate) struct SpectrumCodebook {
    /// 码本号，即 `sect_cb` 的取值 1–11。
    pub(crate) number: u8,
    /// 一个码字覆盖的谱线数 `CB_DIM`，为 2 或 4（表 A.14）。
    pub(crate) dim: u8,
    /// `UNSIGNED_CB`：码字只表示幅值，每条非零谱线另跟一个符号位（表 A.15）。
    pub(crate) unsigned: bool,
    /// `cb_mod`：每条谱线在码字序号中占的进制。
    pub(crate) modulus: u8,
    /// `cb_off`：谱线值加上它得到该位的数字。
    pub(crate) offset: u8,
    /// 按码字序号 `cb_idx` 排列的（码长, 码字）。
    pub(crate) codes: &'static [(u8, u32)],
}

include!(concat!(
    env!(
        "MACINENCODE_SPEC_TABLES",
        "the spec-tables feature needs MACINENCODE_SPEC_TABLES: run tools/gen_spec_tables.py and set it to the output directory"
    ),
    "/asf_tables.rs"
));

#[cfg(test)]
mod tests {
    use super::*;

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

    #[test]
    fn band_offsets_split_the_long_frame_into_quads() {
        assert_eq!(SFB_OFFSETS.len(), NUM_SFB.checked_add(1).expect("不溢出"));
        assert_eq!(SFB_OFFSETS.first(), Some(&0));
        assert_eq!(SFB_OFFSETS.last(), Some(&2048));
        for pair in SFB_OFFSETS.windows(2) {
            let [start, end] = pair else {
                panic!("windows(2) 每次给出两项")
            };
            let width = end.checked_sub(*start).expect("偏移应严格递增");
            // 四维码本按 4 条谱线一组编码，各频带宽度都是 4 的倍数。
            assert!(width > 0 && width.is_multiple_of(4), "频带宽度 {width}");
        }
    }

    #[test]
    fn spectrum_codebooks_match_their_parameters() {
        for (index, book) in SPECTRUM_CODEBOOKS.iter().enumerate() {
            assert_eq!(
                usize::from(book.number),
                index.checked_add(1).expect("不溢出")
            );
            assert!(book.dim == 2 || book.dim == 4);
            let entries = usize::from(book.modulus)
                .checked_pow(u32::from(book.dim))
                .expect("不溢出");
            assert_eq!(book.codes.len(), entries, "码本 {}", book.number);
            if book.unsigned {
                assert_eq!(book.offset, 0, "码本 {}", book.number);
            } else {
                // 有符号码本的取值关于 0 对称：-cb_off..=cb_off。
                let width = book.offset.checked_mul(2).and_then(|w| w.checked_add(1));
                assert_eq!(width, Some(book.modulus), "码本 {}", book.number);
            }
        }
        // 码本 11 的预备幅值 0–16，16 表示其后有扩展码（`TS103190-1:v1.4.1:5.1.2.2`）。
        let escape = SPECTRUM_CODEBOOKS.last().expect("共 11 个码本");
        assert_eq!(
            (escape.number, escape.unsigned, escape.modulus),
            (11, true, 17)
        );
    }

    #[test]
    fn every_codebook_is_a_complete_prefix_code() {
        let codebooks = core::iter::once(SCALEFAC_CODES.as_slice())
            .chain(SPECTRUM_CODEBOOKS.iter().map(|book| book.codes));
        for codes in codebooks {
            // Kraft 和恰为 1：码字长度不超过 32，按 2^32 为单位求和。
            let kraft = codes.iter().fold(0_u64, |sum, &(length, code)| {
                assert!((1..=32).contains(&length));
                assert_eq!(u64::from(code).checked_shr(u32::from(length)), Some(0));
                let unit = 1_u64
                    .checked_shl(32_u32.saturating_sub(u32::from(length)))
                    .expect("移位量小于 64");
                sum.checked_add(unit).expect("不溢出")
            });
            assert_eq!(Some(kraft), 1_u64.checked_shl(32));
            for (index, &(length, code)) in codes.iter().enumerate() {
                for &(other_length, other_code) in codes.iter().skip(index.saturating_add(1)) {
                    let (short, long) = if length <= other_length {
                        ((length, code), (other_length, other_code))
                    } else {
                        ((other_length, other_code), (length, code))
                    };
                    let prefix = long
                        .1
                        .checked_shr(u32::from(long.0.saturating_sub(short.0)));
                    assert_ne!(prefix, Some(short.1), "一个码字是另一个的前缀");
                }
            }
        }
    }
}
