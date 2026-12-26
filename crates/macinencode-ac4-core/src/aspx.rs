//! ADR-0009 M4-2 的最小 A-SPX：动态五点核心的 `var_channel_element` 改用 A-SPX 时写出的配置和逐元素数据。
//!
//! 主表取高分辨率模板、`aspx_start_freq = 7`、`aspx_stop_freq = 0`，即子带 40–62 的 8 组；每个元素在 I 帧写
//! `aspx_xover_subband_offset = 7`，交叉子带 `sbx = 59`，A-SPX 频段只有子带 59–61 一组（伪代码 67、68，
//! `TS103190-1:v1.4.1:5.7.6.3.1.1`、`TS103190-1:v1.4.1:5.7.6.3.1.2`）。低分辨率表和噪声表随之也只有一组
//! （伪代码 69、70）。每路每帧一个 FIXFIX 包络，信号和噪声都只写首组的 F0 码字。
//! 依赖帧沿用最近 I 帧的 A-SPX 配置与各元素的交叉偏移。两声道元素取独立电平（`aspx_balance = 0`）。不用 TNA、正弦添加、
//! FIC/TIC 交织和压扩。
//!
//! A-SPX 只用于 A-JOC 的动态核心，码本随 `ajoc-tables` 由 `tools/gen_spec_tables.py --tables ajoc` 从本地 Part 1
//! 文件生成，不提交。

use crate::bits::BitWriter;
use crate::error::{Error, Result};

include!(concat!(
    env!(
        "MACINENCODE_SPEC_TABLES",
        "the ajoc-tables feature needs MACINENCODE_SPEC_TABLES: run tools/gen_spec_tables.py --tables ajoc and set it to the output directory"
    ),
    "/aspx_tables.rs"
));

/// `aspx_master_freq_scale = 1`：高分辨率模板（表 119）。
const MASTER_FREQ_SCALE: u64 = 1;
/// `aspx_start_freq = 7`：主表从子带 40 开始（表 191）。
const START_FREQ: u64 = 7;
/// `aspx_stop_freq = 0`：主表到子带 62 结束（表 191）。
const STOP_FREQ: u64 = 0;
/// `aspx_xover_subband_offset = 7`：主表第 7 组起，`sbx = 59`（伪代码 68）。
const XOVER_SUBBAND_OFFSET: u64 = 7;

/// 信号包络索引的上限：`ASPX_HCB_ENV_LEVEL_15_F0` 的码字序号 0–70。
pub const MAX_ASPX_SIGNAL_INDEX: u8 = 70;
/// 噪声底索引的上限：`ASPX_HCB_NOISE_LEVEL_F0` 的码字序号 0–29。
pub const MAX_ASPX_NOISE_INDEX: u8 = 29;

const _: () = assert!(ASPX_HCB_ENV_LEVEL_15_F0.len() == MAX_ASPX_SIGNAL_INDEX as usize + 1);
const _: () = assert!(ASPX_HCB_NOISE_LEVEL_F0.len() == MAX_ASPX_NOISE_INDEX as usize + 1);

/// 一路核心信号一帧的 A-SPX 量化值：子带 59–61 的信号包络索引和噪声底索引。
///
/// 解码端按 `64 × 2^(signal / 2)` 恢复包络、按 `2^(6 − noise)` 恢复噪声底（伪代码 82、83，
/// `TS103190-1:v1.4.1:5.7.6.3.5`）。FIXFIX 单包络使量化步长固定为 1.5 dB（`TS103190-1:v1.4.1:4.2.12.2`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AspxEnvelope {
    signal: u8,
    noise: u8,
}

impl AspxEnvelope {
    /// 按量化索引构造。
    ///
    /// # Errors
    ///
    /// `signal` 超过 70 或 `noise` 超过 29 时返回 [`Error::AspxIndexOutOfRange`]。
    pub const fn new(signal: u8, noise: u8) -> Result<Self> {
        if signal > MAX_ASPX_SIGNAL_INDEX {
            return Err(Error::AspxIndexOutOfRange {
                field: "qscf_sig",
                index: signal,
                max: MAX_ASPX_SIGNAL_INDEX,
            });
        }
        if noise > MAX_ASPX_NOISE_INDEX {
            return Err(Error::AspxIndexOutOfRange {
                field: "qscf_noise",
                index: noise,
                max: MAX_ASPX_NOISE_INDEX,
            });
        }
        Ok(Self { signal, noise })
    }

    /// 信号包络索引。
    #[must_use]
    pub const fn signal(self) -> u8 {
        self.signal
    }

    /// 噪声底索引。
    #[must_use]
    pub const fn noise(self) -> u8 {
        self.noise
    }
}

/// M9 的七至十一路共享一个包络组，逐组估计能避免窄带复制源只占一条子带时损失能量。
/// 解码含义见 TS103190-1:v1.4.1:5.7.6.4.2.1，选用哪一种是工程决策（ADR-0020）。
pub(crate) const WIDE_ASPX_SETTINGS: AspxSettings = AspxSettings {
    interpolation: false,
    ..M4_2_ASPX_SETTINGS
};

/// `aspx_config()` 中本子集不受语法约束的字段，以及压扩的关闭写法。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct AspxSettings {
    /// `aspx_interpolation`，逐子带或按包络组估计复制信号功率。
    pub(crate) interpolation: bool,
    /// `aspx_quant_mode_env`。FIXFIX 单包络时解码端改用 1.5 dB，本字段不影响包络编码。
    pub(crate) quant_mode_env: u8,
    /// `aspx_noise_sbg`。`sbz / sbx = 62 / 59` 时任何取值都只得到一个噪声子带组（伪代码 70）。
    pub(crate) noise_sbg: u8,
    /// `aspx_num_env_bits_fixfix`：`tmp_num_env` 用 1 或 2 位。
    pub(crate) num_env_bits_fixfix: u8,
    /// `aspx_freq_res_mode`。取 0 时每个 FIXFIX 包络另写 `aspx_freq_res`。
    pub(crate) freq_res_mode: u8,
    /// `aspx_freq_res_mode = 0` 时写出的 `aspx_freq_res`。高、低分辨率在本频段都只有一组。
    pub(crate) freq_res: bool,
    /// `companding_control(5)` 的 `sync_flag`。
    pub(crate) compand_sync: bool,
    /// `b_compand_avg`：各声道都不压扩时，是否按帧平均增益。
    pub(crate) compand_avg: bool,
}

/// M4-2 写出的取值，与 ADR-0009 复测中 DRP 实解过的动态 A-SPX 码流相同：`aspx_quant_mode_env = 0`、
/// `aspx_noise_sbg = 0`、`aspx_num_env_bits_fixfix = 0`、`aspx_freq_res_mode = 3`（缺省高分辨率，不写
/// `aspx_freq_res`），压扩写 `sync_flag = 1`、`b_compand_on = 0`、`b_compand_avg = 0`。复测记录没有列出这几项，
/// 由六条对照码流的 SHA-256 唯一确定。
pub(crate) const M4_2_ASPX_SETTINGS: AspxSettings = AspxSettings {
    interpolation: true,
    quant_mode_env: 0,
    noise_sbg: 0,
    num_env_bits_fixfix: 0,
    freq_res_mode: 3,
    freq_res: false,
    compand_sync: true,
    compand_avg: false,
};

/// `aspx_config()`（`TS103190-1:v1.4.1:4.2.12.1` 表 50），I 帧写在 `var_channel_element()` 中。
/// 五路沿用 ADR-0009 的逐子带插值。预平坦化和限幅器均关闭。
pub(crate) fn write_aspx_config(w: &mut BitWriter, settings: &AspxSettings) -> Result<()> {
    w.write_bits(u64::from(settings.quant_mode_env), 1)?; // aspx_quant_mode_env
    w.write_bits(START_FREQ, 3)?; // aspx_start_freq
    w.write_bits(STOP_FREQ, 2)?; // aspx_stop_freq
    w.write_bits(MASTER_FREQ_SCALE, 1)?; // aspx_master_freq_scale
    w.write_bool(settings.interpolation)?; // aspx_interpolation（表 120）
    w.write_bool(false)?; // aspx_preflat（表 121）
    w.write_bool(false)?; // aspx_limiter（表 122）
    w.write_bits(u64::from(settings.noise_sbg), 2)?; // aspx_noise_sbg
    w.write_bits(u64::from(settings.num_env_bits_fixfix), 1)?; // aspx_num_env_bits_fixfix
    w.write_bits(u64::from(settings.freq_res_mode), 2) // aspx_freq_res_mode（表 124）
}

/// `companding_control(5)`（`TS103190-1:v1.4.1:4.2.11` 表 49）：各声道都不压扩。
pub(crate) fn write_companding_off(w: &mut BitWriter, settings: &AspxSettings) -> Result<()> {
    w.write_bool(settings.compand_sync)?; // sync_flag
    let channels = if settings.compand_sync { 1 } else { 5 };
    for _ in 0..channels {
        w.write_bool(false)?; // b_compand_on（表 116）
    }
    w.write_bool(settings.compand_avg) // b_compand_avg（表 117）
}

/// `aspx_data_2ch(b_iframe)`（`TS103190-1:v1.4.1:4.2.12.3` 表 52），`pair` 依次为元素的两个声道。
pub(crate) fn write_aspx_data_2ch(
    w: &mut BitWriter,
    settings: &AspxSettings,
    iframe: bool,
    pair: [AspxEnvelope; 2],
) -> Result<()> {
    if iframe {
        w.write_bits(XOVER_SUBBAND_OFFSET, 3)?; // aspx_xover_subband_offset
    }
    write_fixfix_framing(w, settings)?; // aspx_framing(0)
    w.write_bool(false)?; // aspx_balance = 0：两声道各自编码（表 125）
    write_fixfix_framing(w, settings)?; // aspx_framing(1)
    for _ in pair {
        write_frequency_delta_dir(w)?; // aspx_delta_dir(0)、aspx_delta_dir(1)
    }
    // aspx_hfgen_iwc_2ch(0)（表 56）：一个噪声子带组。
    for _ in pair {
        w.write_bits(0, 2)?; // aspx_tna_mode[ch][0] = None（表 131）
    }
    w.write_bool(false)?; // aspx_ah_left
    w.write_bool(false)?; // aspx_ah_right
    w.write_bool(false)?; // aspx_fic_present
    w.write_bool(false)?; // aspx_tic_present
    for envelope in pair {
        write_code(w, &ASPX_HCB_ENV_LEVEL_15_F0, envelope.signal)?; // aspx_data_sig[ch]
    }
    for envelope in pair {
        write_code(w, &ASPX_HCB_NOISE_LEVEL_F0, envelope.noise)?; // aspx_data_noise[ch]
    }
    Ok(())
}

/// `aspx_data_1ch(b_iframe)`（`TS103190-1:v1.4.1:4.2.12.2` 表 51）。
pub(crate) fn write_aspx_data_1ch(
    w: &mut BitWriter,
    settings: &AspxSettings,
    iframe: bool,
    envelope: AspxEnvelope,
) -> Result<()> {
    if iframe {
        w.write_bits(XOVER_SUBBAND_OFFSET, 3)?; // aspx_xover_subband_offset
    }
    write_fixfix_framing(w, settings)?; // aspx_framing(0)
    write_frequency_delta_dir(w)?; // aspx_delta_dir(0)
    // aspx_hfgen_iwc_1ch()（表 55）：一个噪声子带组。
    w.write_bits(0, 2)?; // aspx_tna_mode[0] = None（表 131）
    w.write_bool(false)?; // aspx_ah_present
    w.write_bool(false)?; // aspx_fic_present
    w.write_bool(false)?; // aspx_tic_present
    write_code(w, &ASPX_HCB_ENV_LEVEL_15_F0, envelope.signal)?; // aspx_data_sig[0]
    write_code(w, &ASPX_HCB_NOISE_LEVEL_F0, envelope.noise) // aspx_data_noise[0]
}

/// FIXFIX 单包络的 `aspx_framing(ch)`（`TS103190-1:v1.4.1:4.2.12.4` 表 53、表 126）。
fn write_fixfix_framing(w: &mut BitWriter, settings: &AspxSettings) -> Result<()> {
    w.write_bits(0b0, 1)?; // aspx_int_class = FIXFIX
    let width = u32::from(settings.num_env_bits_fixfix).saturating_add(1);
    w.write_bits(0, width)?; // tmp_num_env = 0：aspx_num_env = 1
    if settings.freq_res_mode == 0 {
        w.write_bool(settings.freq_res)?; // aspx_freq_res[ch][0]
    }
    Ok(())
}

/// `aspx_delta_dir(ch)`（`TS103190-1:v1.4.1:4.2.12.5` 表 54）：一个信号包络和一个噪声包络，都按频率方向编码。
fn write_frequency_delta_dir(w: &mut BitWriter) -> Result<()> {
    w.write_bool(false)?; // aspx_sig_delta_dir[ch][0] = FREQ
    w.write_bool(false) // aspx_noise_delta_dir[ch][0] = FREQ
}

/// F0 码本中序号为 `index` 的码字。构造 [`AspxEnvelope`] 时已核对范围。
fn write_code(w: &mut BitWriter, book: &[(u8, u32)], index: u8) -> Result<()> {
    let &(length, code) = book
        .get(usize::from(index))
        .ok_or(Error::AspxIndexOutOfRange {
            field: "aspx_hcw",
            index,
            max: u8::try_from(book.len().saturating_sub(1)).unwrap_or(u8::MAX),
        })?;
    w.write_bits(u64::from(code), u32::from(length))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 编进来的码表出自当前 MANIFEST 所列的文件。
    #[test]
    fn tables_come_from_the_current_manifest() {
        let manifest = include_str!("../../../spec/MANIFEST.json");
        for (id, sha256) in SOURCES {
            let entry = manifest
                .split('{')
                .find(|entry| entry.contains(&format!("\"id\": \"{id}\"")))
                .expect("MANIFEST 应列出该来源");
            assert!(entry.contains(&format!("\"sha256\": \"{sha256}\"")), "{id}");
        }
    }

    fn bits(write: impl FnOnce(&mut BitWriter) -> Result<()>) -> String {
        let mut w = BitWriter::new(16).expect("上限合法");
        write(&mut w).expect("放得下");
        w.bit_string()
    }

    fn code(book: &[(u8, u32)], index: u8) -> String {
        let (length, code) = book.get(usize::from(index)).copied().expect("码字");
        format!("{code:0width$b}", width = usize::from(length))
    }

    /// `aspx_config()` 的 15 位依次为：量化模式、起止频率、模板、插值、预平坦化、限幅器、噪声组参数、
    /// FIXFIX 的包络数位宽和频率分辨率模式。压扩只写一个同步标志和一路关闭（表 49、50）。
    #[test]
    fn config_and_companding_follow_the_syntax_tables() {
        let settings = M4_2_ASPX_SETTINGS;
        assert_eq!(
            bits(|w| write_aspx_config(w, &settings)),
            "0".to_owned() + "111" + "00" + "1" + "1" + "0" + "0" + "00" + "0" + "11"
        );
        assert_eq!(
            bits(|w| write_aspx_config(w, &WIDE_ASPX_SETTINGS)),
            "011100100000011"
        );
        assert_eq!(bits(|w| write_companding_off(w, &settings)), "100");
        let per_channel = AspxSettings {
            compand_sync: false,
            ..settings
        };
        assert_eq!(bits(|w| write_companding_off(w, &per_channel)), "0000000");
    }

    /// 单声道元素：I 帧先写 3 位交叉子带偏移，FIXFIX 单包络占 2 位，两个频率方向标志，
    /// 一组 TNA 和三个工具标志都为零，最后是信号与噪声的 F0 码字（表 51、53–55、57、58）。
    #[test]
    fn one_channel_data_writes_the_offset_only_in_i_frames() {
        let settings = M4_2_ASPX_SETTINGS;
        let envelope = AspxEnvelope::new(32, 12).expect("索引合法");
        let body = "00".to_owned()
            + "00"
            + "00"
            + "000"
            + &code(&ASPX_HCB_ENV_LEVEL_15_F0, 32)
            + &code(&ASPX_HCB_NOISE_LEVEL_F0, 12);
        assert_eq!(
            bits(|w| write_aspx_data_1ch(w, &settings, true, envelope)),
            "111".to_owned() + &body
        );
        assert_eq!(
            bits(|w| write_aspx_data_1ch(w, &settings, false, envelope)),
            body
        );
    }

    /// 双声道元素独立编码两声道：两份分帧之间是 `aspx_balance = 0`，信号码字在前、噪声码字在后，
    /// 每类先第一声道（表 52、56）。
    #[test]
    fn two_channel_data_codes_both_channels_separately() {
        let settings = M4_2_ASPX_SETTINGS;
        let first = AspxEnvelope::new(0, 29).expect("索引合法");
        let second = AspxEnvelope::new(70, 0).expect("索引合法");
        let expected = "111".to_owned()
            + "00"
            + "0"
            + "00"
            + "0000"
            + "0000"
            + "0000"
            + &code(&ASPX_HCB_ENV_LEVEL_15_F0, 0)
            + &code(&ASPX_HCB_ENV_LEVEL_15_F0, 70)
            + &code(&ASPX_HCB_NOISE_LEVEL_F0, 29)
            + &code(&ASPX_HCB_NOISE_LEVEL_F0, 0);
        assert_eq!(
            bits(|w| write_aspx_data_2ch(w, &settings, true, [first, second])),
            expected
        );
    }

    #[test]
    fn indices_are_limited_to_the_codebooks() {
        assert!(AspxEnvelope::new(70, 29).is_ok());
        assert_eq!(
            AspxEnvelope::new(71, 0),
            Err(Error::AspxIndexOutOfRange {
                field: "qscf_sig",
                index: 71,
                max: 70
            })
        );
        assert_eq!(
            AspxEnvelope::new(0, 30),
            Err(Error::AspxIndexOutOfRange {
                field: "qscf_noise",
                index: 30,
                max: 29
            })
        );
    }
}
