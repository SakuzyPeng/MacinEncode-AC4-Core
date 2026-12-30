//! 重建 ADR-0007、0008、0009 的 DRP 对照。A-JOC 核心只有一路发声，矩阵系数由用例指定。
//! 固定字段见 `TS103190-2:v1.3.1:6.2.1.9`、`6.2.3.4`、`6.2.5`。
//! 历史对照保留原 SHA-256。逐对象关闭 trim 后的同一组参数另与 [`write_ajoc_frame`] 逐字节核对。
use super::*;
use crate::ajoc::{
    AJOC_NUM_BANDS, AjocDiffCoding, AjocMatrix, AjocQuantization, write_ajoc_huff_data,
};
use crate::aspx::AspxEnvelope;
use crate::mdct::{LONG_BLOCK_LINES, LONG_BLOCK_WINDOW, LongFrameMdct};
use crate::oamd::{
    OamdBlock, ObjectGain, ObjectPosition, ObjectProperties, write_object_info_block,
    write_timing_data,
};
use sha2::{Digest, Sha256};

mod lfe_timing;

const SWITCH_FRAME: u16 = 12;

#[derive(Clone, Copy)]
enum Control {
    Impulse { sample: usize, step: bool },
    CrossQuantization(AjocDiffCoding<'static>),
    Gain { db: i8, index: u8 },
}

impl Control {
    fn centre_spectrum(self, k: u16, mdct: &LongFrameMdct) -> Result<LongFrameSpectrum> {
        if let Self::Impulse { sample, .. } = self {
            let mut block = [0.0; LONG_BLOCK_WINDOW];
            // 首个窗从输入采样 −2048 起算。
            let frame_start = usize::from(k).saturating_mul(LONG_BLOCK_LINES);
            let offset = sample
                .saturating_add(LONG_BLOCK_LINES)
                .checked_sub(frame_start);
            if let Some(slot) = offset.and_then(|i| block.get_mut(i)) {
                *slot = 16_384.0;
            }
            LongFrameSpectrum::quantize(&mdct.forward(&block), 126)
        } else {
            LongFrameSpectrum::quantize(&mdct.forward(&[1024.0; LONG_BLOCK_WINDOW]), 136)
        }
    }

    fn stream(self, mdct: &LongFrameMdct, trim: ObjectTrim) -> Result<Vec<u8>> {
        let gain = match self {
            Self::Gain { db, .. } => ObjectGain::from_db(db)?,
            _ => ObjectGain::UNITY,
        };
        let centre = ObjectProperties {
            gain,
            position: ObjectPosition::new(31, 0, 0)?,
        };
        let timing = OamdFrame::new(0, vec![OamdBlock::new(0, 0, vec![centre])?])?;
        let mut stream = Vec::new();
        for k in 0..26 {
            let dependent = matches!(self, Self::CrossQuantization(_)) && k == SWITCH_FRAME;
            let mut audio = BitWriter::new(8192)?;
            write_centre_core(&mut audio, &self.centre_spectrum(k, mdct)?)?;
            self.write_parameters(&mut audio, k)?;
            audio.write_bits(0b10000, 5)?; // DE config, keep=0, max_gain=0, main_dlg=0
            audio.write_bool(true)?; // b_umx_timing
            write_timing_data(&mut audio, &timing)?;
            write_object_info_block(&mut audio, centre, !dependent, trim)?;
            stream.extend(sync_frame(
                k,
                !dependent,
                AjocDownmix::Static,
                0,
                &audio_substream_bytes(audio)?,
            )?);
        }
        Ok(stream)
    }

    /// A-JOC 写帧器能表达的用例在第 `k` 帧写的细量化索引：五列相同。粗量化切换用例返回 `None`。
    fn fine_index(self, k: u16) -> Option<u8> {
        match self {
            Self::Impulse { step, .. } => Some(if step && k < SWITCH_FRAME { 50 } else { 60 }),
            Self::Gain { index, .. } => Some(index),
            Self::CrossQuantization(_) => None,
        }
    }

    /// 用 [`write_ajoc_frame`] 重建同一条码流。
    fn library_stream(self, mdct: &LongFrameMdct) -> Result<Option<Vec<u8>>> {
        let gain = match self {
            Self::Gain { db, .. } => ObjectGain::from_db(db)?,
            _ => ObjectGain::UNITY,
        };
        let centre = ObjectProperties {
            gain,
            position: ObjectPosition::new(31, 0, 0)?,
        };
        let oamd = OamdFrame::new(0, vec![OamdBlock::new(0, 0, vec![centre])?])?;
        let mut stream = Vec::new();
        for k in 0..26 {
            let Some(index) = self.fine_index(k) else {
                return Ok(None);
            };
            let core = centre_core(self.centre_spectrum(k, mdct)?);
            let dry = [[[index; AJOC_PARAMETER_BANDS]; AJOC_CORE_CHANNELS]];
            let raw = write_ajoc_frame(
                SequenceCounter::new(k)?,
                AjocDownmix::Static,
                &core,
                &dry,
                &oamd,
                8192,
            )?;
            stream.extend(crate::write_sync_frame(&raw)?);
        }
        Ok(Some(stream))
    }

    fn write_parameters(self, w: &mut BitWriter, k: u16) -> Result<()> {
        use AjocDiffCoding::ImplicitFrequency;
        use AjocQuantization::{Coarse, Fine};
        let (band_code, quantization, index, coding) = match self {
            Self::Impulse { step, .. } => (
                0,
                Fine,
                if step && k < SWITCH_FRAME { 50 } else { 60 },
                ImplicitFrequency,
            ),
            Self::Gain { index, .. } => (0, Fine, index, ImplicitFrequency),
            Self::CrossQuantization(_) if k < SWITCH_FRAME => (7, Fine, 51, ImplicitFrequency),
            Self::CrossQuantization(coding) if k == SWITCH_FRAME => (7, Coarse, 50, coding),
            Self::CrossQuantization(_) => (7, Coarse, 50, ImplicitFrequency),
        };
        w.write_bits(0, 3)?; // ajoc_num_decorr
        w.write_bool(true)?; // ajoc_object_present
        w.write_bits(1, 2)?; // ajoc_num_dpoints
        w.write_bits(0, 5)?; // ajoc_start_pos
        w.write_bits(0, 6)?; // ajoc_ramp_len_minus1
        w.write_bits(band_code as u64, 3)?;
        w.write_bool(quantization == Coarse)?;
        w.write_bool(false)?; // ajoc_sparse_select
        w.write_bool(matches!(coding, ImplicitFrequency))?; // ajoc_b_nodt
        let bands = *AJOC_NUM_BANDS.get(band_code).expect("测试中的三位码值");
        let values = vec![index; bands];
        for _ in 0..5 {
            write_ajoc_huff_data(w, AjocMatrix::Dry, quantization, &values, coding)?;
        }
        Ok(())
    }
}

/// 只有中置的 5.0 核心，静音声道与 [`write_centre_core`] 的相同。
fn centre_core(centre: LongFrameSpectrum) -> [LongFrameSpectrum; AJOC_CORE_CHANNELS] {
    let silent = LongFrameSpectrum::zero(136);
    [
        silent.clone(),
        silent.clone(),
        centre,
        silent.clone(),
        silent,
    ]
}

/// 用 [`write_ajoc_frame`] 重建 15 对象的电平对照：只有第 14 行的中置列写 `centre_index`。
fn library_marker(
    spectrum: &LongFrameSpectrum,
    centre: ObjectProperties,
    centre_index: u8,
) -> Result<Vec<u8>> {
    let core = centre_core(spectrum.clone());
    let mut dry = vec![[[50; AJOC_PARAMETER_BANDS]; AJOC_CORE_CHANNELS]; 15];
    if let Some(column) = dry.get_mut(14).and_then(|row| row.get_mut(2)) {
        *column = [centre_index; AJOC_PARAMETER_BANDS];
    }
    let oamd = OamdFrame::new(0, vec![OamdBlock::new(0, 0, vec![centre; 15])?])?;
    let mut stream = Vec::new();
    for k in 0..12 {
        let raw = write_ajoc_frame(
            SequenceCounter::new(k)?,
            AjocDownmix::Static,
            &core,
            &dry,
            &oamd,
            8192,
        )?;
        stream.extend(crate::write_sync_frame(&raw)?);
    }
    Ok(stream)
}

fn write_centre_core(w: &mut BitWriter, centre: &LongFrameSpectrum) -> Result<()> {
    let silent = LongFrameSpectrum::zero(136);
    w.write_bits(0, 3)?; // 5_X_codec_mode = SIMPLE，核心 5.0 没有 LFE
    write_five_fullband_channels(w, [&silent, &silent, centre, &silent, &silent])
}

fn audio_substream_bytes(mut audio: BitWriter) -> Result<Vec<u8>> {
    audio.byte_align();
    let mut sub = BitWriter::new(8192)?;
    sub.write_bits(whole_bytes(&audio) as u64, 15)?;
    sub.write_bool(false)?; // b_more_bits
    sub.append(&audio)?;
    write_metadata(&mut sub)?;
    sub.byte_align();
    sub.finish()
}

fn sync_frame(
    k: u16,
    independent: bool,
    downmix: AjocDownmix,
    upmix_signals_minus_one: u8,
    audio_substream: &[u8],
) -> Result<Vec<u8>> {
    let mut w = BitWriter::new(8192)?;
    w.write_bits(BITSTREAM_VERSION, 2)?;
    w.write_bits(u64::from(k), 10)?;
    w.write_bool(false)?; // b_wait_frames
    w.write_bits(FS_INDEX, 1)?;
    w.write_bits(FRAME_RATE_INDEX, 4)?;
    w.write_bool(independent)?;
    w.write_bits(0b100, 3)?; // single presentation, no payload base or program id
    write_presentation_v1_info(&mut w, Layout::FiveOne)?; // md_compat=1, presentation_index=1
    w.write_bits(0b101001, 6)?; // substreams_present, hsf_ext, single, channel_coded, oamd_substream, ajoc
    match downmix {
        AjocDownmix::Static => w.write_bits(0b01, 2)?, // no LFE, static downmix
        AjocDownmix::Dynamic => {
            w.write_bits(0b00, 2)?; // no LFE, dynamic downmix
            w.write_bits(4, 4)?; // five downmix signals
            w.write_bool(true)?; // b_dyn_objects_only
        }
    }
    w.write_bits(0b1100, 4)?; // common data present, common data 100
    w.write_bits(u64::from(upmix_signals_minus_one), 4)?;
    w.write_bool(true)?; // b_dyn_objects_only
    w.write_bits(0, 2)?; // b_sf_multiplier, b_bitrate_info
    w.write_bool(independent)?; // b_audio_ndot
    w.write_bits(0, 3)?; // substream_index, b_content_type
    // ADR-0008、ADR-0009 的附加 presentation 位和对齐填充全为零，三个字节与 5.1 对照相同。
    let presentation = presentation_substream(Layout::FiveOne, 64)?;
    write_substream_index_table(&mut w, &[audio_substream.len(), presentation.len()])?;
    w.byte_align();
    w.write_bytes(audio_substream)?;
    w.write_bytes(&presentation)?;
    crate::write_sync_frame(&w.finish()?)
}

/// ADR-0008 电平负对照。15 行中只有最后一行从中置取信号，正、负例共用核心和 OAMD。
fn marker_substream(
    spectrum: &LongFrameSpectrum,
    timing: &OamdFrame,
    centre: ObjectProperties,
    centre_index: u8,
    trim: ObjectTrim,
) -> Result<Vec<u8>> {
    let mut audio = BitWriter::new(8192)?;
    write_centre_core(&mut audio, spectrum)?;
    audio.write_bits(0, 3)?; // 无去相关器
    audio.write_bits(0x7fff, 15)?; // 15 个对象都有参数
    audio.write_bits(1, 2)?; // 一个数据点
    audio.write_bits(0, 11)?; // 起始时隙 0，斜坡长度 1
    for _ in 0..15 {
        audio.write_bits(0, 5)?; // 23 个参数带，细量化，稠密矩阵
    }
    audio.write_bool(true)?; // ajoc_b_nodt
    for row in 0..15 {
        for column in 0..5 {
            let q = if (row, column) == (14, 2) {
                centre_index
            } else {
                50
            };
            write_ajoc_huff_data(
                &mut audio,
                AjocMatrix::Dry,
                AjocQuantization::Fine,
                &[q; 23],
                AjocDiffCoding::ImplicitFrequency,
            )?;
        }
    }
    audio.write_bits(0b1000, 4)?; // DE config, keep=0, max_gain=0
    audio.write_bits(0, 15)?; // de_main_dlg_flag
    audio.write_bool(true)?; // b_umx_timing
    write_timing_data(&mut audio, timing)?;
    for _ in 0..15 {
        write_object_info_block(&mut audio, centre, true, trim)?;
    }
    audio_substream_bytes(audio)
}

#[test]
fn reproduce_drp_controls() -> std::result::Result<(), Box<dyn std::error::Error>> {
    use Control::{CrossQuantization, Gain, Impulse};
    let impulse = |sample, step| Impulse { sample, step };
    let gain = |db, index| Gain { db, index };
    let time = AjocDiffCoding::Cheaper {
        reference: &[51],
        reference_quantization: AjocQuantization::Fine,
    };
    // 每项摘要来自 docs/verification/ajoc-controls-d8ec245.json 对应的 DRP 输入。
    let cases = [
        (
            "23552-always.ac4",
            impulse(23552, false),
            "d8a7992de2eb5a72bee769448dd51dfc2cd9f1b5a9b77a55bc17313f72b8d5d6",
        ),
        (
            "23552-step.ac4",
            impulse(23552, true),
            "6ed94f16cffda2bd14db13d7d006b7bd66dc0dacaa823375f2bbd6bf8b5e01bf",
        ),
        (
            "23744-always.ac4",
            impulse(23744, false),
            "1d3cbfe7cf92cf49eaf0e0cd83b2e472b4cab8486d312726c282fa1188a603ff",
        ),
        (
            "23744-step.ac4",
            impulse(23744, true),
            "173908d99c9e6274adce5fc1a62ecc6f7ee1da9442cbc86dc9eb3363c2d4b308",
        ),
        (
            "cross-frequency.ac4",
            CrossQuantization(AjocDiffCoding::Frequency),
            "1c6e8c2a5a2d3b763f12a0b1059d37a7b235dd08db931c27ae1c43126fc8d267",
        ),
        (
            "cross-time.ac4",
            CrossQuantization(time),
            "d2aafed37819e38f950db5db5dad66dfa4e437b0597374ce8bed2f2f6de49b37",
        ),
        (
            "gain-unity.ac4",
            gain(0, 60),
            "0c6190d0ea8e9b0e13154fa6063a01cbf9078a5ce639f628d2549e33e59f9f95",
        ),
        (
            "gain-plus12.ac4",
            gain(12, 53),
            "f88cc2e7ad3e81ca6368783c593b66bca67a5955cb9140655e958975a0919454",
        ),
        (
            "gain-minus20.ac4",
            gain(-20, 100),
            "4329614082c8ce8ddc0760d36a75f9a876c8d98b34272feb288ae3b33d2e78b3",
        ),
    ];
    let output = std::env::var_os("MACINENCODE_AJOC_PROBE_PARENT")
        .map(|parent| {
            tempfile::Builder::new()
                .prefix("ajoc-probes-")
                .tempdir_in(parent)
        })
        .transpose()?;
    let mdct = LongFrameMdct::new();
    let verify = |name: &str, stream: &[u8], expected: &str| -> std::io::Result<()> {
        assert_eq!(format!("{:x}", Sha256::digest(stream)), expected, "{name}");
        if let Some(dir) = &output {
            std::fs::write(dir.path().join(name), stream)?;
        }
        Ok(())
    };
    let mut rebuilt = 0;
    for (name, control, expected) in cases {
        verify(name, &control.stream(&mdct, ObjectTrim::Default)?, expected)?;
        if let Some(stream) = control.library_stream(&mdct)? {
            assert_eq!(
                stream,
                control.stream(&mdct, ObjectTrim::Disabled)?,
                "{name}"
            );
            rebuilt += 1;
        }
    }
    assert_eq!(rebuilt, 7, "四条脉冲和三条增益对照");
    let block = std::array::from_fn(|i| {
        4096.0 * libm::sin(std::f64::consts::TAU * 4500.0 * i as f64 / 48000.0)
    });
    let spectrum = LongFrameSpectrum::quantize(&mdct.forward(&block), 136)?;
    let centre = ObjectProperties {
        gain: ObjectGain::UNITY,
        position: ObjectPosition::new(31, 0, 0)?,
    };
    let timing = OamdFrame::new(0, vec![OamdBlock::new(0, 0, vec![centre])?])?;
    let mut reference = Vec::new();
    for k in 0..12 {
        let raw = write_object_frame(
            SequenceCounter::new(k)?,
            std::slice::from_ref(&spectrum),
            &timing,
            8192,
        )?;
        reference.extend(crate::write_sync_frame(&raw)?);
    }
    verify(
        "marker-direct.ac4",
        &reference,
        "c1c95488f0810beba494385977b12ec725a8da7eeacd2504314f99268e77459d",
    )?;
    for (name, q, expected) in [
        (
            "marker-q60.ac4",
            60,
            "385874418877aa2301bdd3e8de965f7c7805b76c31403e8ae2e8d4c26eccd567",
        ),
        (
            "marker-q55.ac4",
            55,
            "827e943471127b691f1bf111aaedf136a81d4d70deaffd0d4f0c17ba106a7657",
        ),
    ] {
        let stream = |trim| -> Result<Vec<u8>> {
            let sub = marker_substream(&spectrum, &timing, centre, q, trim)?;
            let mut stream = Vec::new();
            for k in 0..12 {
                stream.extend(sync_frame(k, true, AjocDownmix::Static, 14, &sub)?);
            }
            Ok(stream)
        };
        verify(name, &stream(ObjectTrim::Default)?, expected)?;
        assert_eq!(
            library_marker(&spectrum, centre, q)?,
            stream(ObjectTrim::Disabled)?,
            "{name}"
        );
    }
    if let Some(dir) = output {
        eprintln!("A-JOC controls: {}", dir.keep().display());
    }
    Ok(())
}

/// ADR-0009 受控码流中零基帧 12 的写法。
#[derive(Clone, Copy, PartialEq, Eq)]
enum Frame12 {
    /// 与其他帧相同，独立帧。
    Independent,
    /// 上混块移到采样 32，两份 OAMD 共用依赖帧标志。
    Shared,
    /// 负对照：同一依赖帧中，核心首块按自身的独立状态省去复用和差分标志。
    CoreLocal,
}

/// ADR-0009 的单脉冲对照：有声谱放在核心列 `channel`，其余四列为零谱；一个 0 dB 中置上混对象。
#[derive(Clone, Copy)]
struct DynamicControl {
    channel: usize,
    sample: usize,
    step: bool,
    /// 量化前把零基 MDCT 谱线 1888–2047 置零，使 A-SPX 对照共用同一核心谱。
    zero_high: bool,
    frame12: Frame12,
    /// 动态核心改用 A-SPX 时，五路共用的包络与噪声索引。
    aspx: Option<AspxEnvelope>,
}

impl DynamicControl {
    fn anchor(channel: usize) -> Self {
        Self {
            channel,
            sample: 23552,
            step: false,
            zero_high: false,
            frame12: Frame12::Independent,
            aspx: None,
        }
    }

    fn core(self, k: u16, mdct: &LongFrameMdct) -> Result<[LongFrameSpectrum; AJOC_CORE_CHANNELS]> {
        let mut block = [0.0; LONG_BLOCK_WINDOW];
        // 首个窗从输入采样 −2048 起算。
        let frame_start = usize::from(k).saturating_mul(LONG_BLOCK_LINES);
        let offset = self
            .sample
            .saturating_add(LONG_BLOCK_LINES)
            .checked_sub(frame_start);
        if let Some(slot) = offset.and_then(|i| block.get_mut(i)) {
            *slot = 16_384.0;
        }
        let mut lines = mdct.forward(&block);
        if self.zero_high {
            for line in lines.iter_mut().skip(1888) {
                *line = 0.0;
            }
        }
        let mut core = std::array::from_fn(|_| LongFrameSpectrum::zero(136));
        if let Some(slot) = core.get_mut(self.channel) {
            *slot = LongFrameSpectrum::quantize(&lines, 126)?;
        }
        Ok(core)
    }

    fn dependent(self, k: u16) -> bool {
        self.frame12 != Frame12::Independent && k == SWITCH_FRAME
    }

    fn upmix_oamd(self, k: u16) -> Result<OamdFrame> {
        let centre = ObjectProperties {
            gain: ObjectGain::UNITY,
            position: ObjectPosition::new(31, 0, 0)?,
        };
        let factor = u8::from(self.dependent(k));
        OamdFrame::new(0, vec![OamdBlock::new(factor, 0, vec![centre])?])
    }

    /// 按复测时的写法逐段拼出各同步帧，上混块用 `trim`。
    fn frames(
        self,
        downmix: AjocDownmix,
        trim: ObjectTrim,
        mdct: &LongFrameMdct,
    ) -> Result<Vec<Vec<u8>>> {
        let envelopes = self.aspx.map(|envelope| [envelope; AJOC_CORE_CHANNELS]);
        let aspx = envelopes.as_ref().map(|envelopes| AspxCore {
            envelopes,
            settings: &ASPX_SETTINGS,
        });
        let mut frames = Vec::new();
        for k in 0..26 {
            let core = self.core(k, mdct)?;
            let dependent = self.dependent(k);
            let mut audio = BitWriter::new(8192)?;
            match downmix {
                AjocDownmix::Static => {
                    let [left, right, centre, left_surround, right_surround] = &core;
                    audio.write_bits(0, 3)?; // 5_X_codec_mode = SIMPLE
                    write_five_fullband_channels(
                        &mut audio,
                        [left, right, centre, left_surround, right_surround],
                    )?;
                }
                AjocDownmix::Dynamic => {
                    audio.write_bool(false)?; // b_some_signals_inactive
                    write_dynamic_core(&mut audio, &core, !dependent, aspx, None)?;
                    audio.write_bool(true)?; // b_dmx_timing
                    let core_oamd = dynamic_core_oamd(crate::frame::AjocCoreLayout::Five)?;
                    write_timing_data(&mut audio, &core_oamd)?;
                    let no_delta = !dependent || self.frame12 == Frame12::CoreLocal;
                    for block in core_oamd.blocks() {
                        for &object in block.objects() {
                            write_object_info_block(
                                &mut audio,
                                object,
                                no_delta,
                                ObjectTrim::Disabled,
                            )?;
                        }
                    }
                    audio.write_bool(false)?; // b_oamd_extension_present
                }
            }
            let parameters = Control::Impulse {
                sample: self.sample,
                step: self.step,
            };
            parameters.write_parameters(&mut audio, k)?;
            audio.write_bits(0b10000, 5)?; // DE config, keep=0, max_gain=0, main_dlg=0
            audio.write_bool(true)?; // b_umx_timing
            let upmix = self.upmix_oamd(k)?;
            write_timing_data(&mut audio, &upmix)?;
            for block in upmix.blocks() {
                for &object in block.objects() {
                    write_object_info_block(&mut audio, object, !dependent, trim)?;
                }
            }
            let sub = audio_substream_bytes(audio)?;
            frames.push(sync_frame(k, !dependent, downmix, 0, &sub)?);
        }
        Ok(frames)
    }

    /// 用 [`write_ajoc_frame`] 或 [`write_aspx_ajoc_frame`] 重建同一组帧，上混块逐对象关闭 trim。
    /// 负对照无法由写帧器写出。
    fn library_frames(self, downmix: AjocDownmix, mdct: &LongFrameMdct) -> Result<Vec<Vec<u8>>> {
        let mut frames = Vec::new();
        for k in 0..26 {
            let index = if self.step && k < SWITCH_FRAME {
                50
            } else {
                60
            };
            let dry = [[[index; AJOC_PARAMETER_BANDS]; AJOC_CORE_CHANNELS]];
            let counter = SequenceCounter::new(k)?;
            let core = self.core(k, mdct)?;
            let oamd = self.upmix_oamd(k)?;
            let raw = match self.aspx {
                None => write_ajoc_frame(counter, downmix, &core, &dry, &oamd, 8192)?,
                Some(envelope) => {
                    let envelopes = [envelope; AJOC_CORE_CHANNELS];
                    write_aspx_ajoc_frame(counter, &core, &envelopes, &dry, &oamd, 8192)?
                }
            };
            frames.push(crate::write_sync_frame(&raw)?);
        }
        Ok(frames)
    }
}

/// ADR-0009 的动态 SIMPLE 与 A-SPX 对照。各摘要来自 动态核心对照记录（6a9f915） 中 DRP 实解的输入。
/// 五锚点、依赖帧和高频包络对照的上混块沿用 ADR-0008 历史对照的缺省 trim；时序对照的上混块逐对象关闭 trim，
/// 直接由 [`write_ajoc_frame`] 或 [`write_aspx_ajoc_frame`] 写出。
#[test]
fn reproduce_dynamic_controls() -> std::result::Result<(), Box<dyn std::error::Error>> {
    use AjocDownmix::{Dynamic, Static};
    let output = std::env::var_os("MACINENCODE_AJOC_PROBE_PARENT")
        .map(|parent| {
            tempfile::Builder::new()
                .prefix("dynamic-controls-")
                .tempdir_in(parent)
        })
        .transpose()?;
    let verify = |name: &str, frames: &[Vec<u8>], expected: &str| -> std::io::Result<()> {
        let stream = frames.concat();
        assert_eq!(format!("{:x}", Sha256::digest(&stream)), expected, "{name}");
        if let Some(dir) = &output {
            let path = dir.path().join(name);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(path, stream)?;
        }
        Ok(())
    };
    let mdct = LongFrameMdct::new();
    let anchors = [
        (
            "pos-0",
            "362afcbe77855ee00a9baaa8c2a9eef7aba3b39befd533be55c7f0d7c9c68b27",
            "93ce80a124fce5e8f6fcf857c8575aa8a7b60db699ee76a1d24dd9f83f2e7174",
        ),
        (
            "pos-1",
            "02baa429f59b584d625cbc9041452ddb11635c93b6b7915ef934f82779d3d0de",
            "16be0ca4a982c3408ee91ec62a86c9cc14708923601bc430f3dc8320eefeec3c",
        ),
        (
            "23552-always",
            "d8a7992de2eb5a72bee769448dd51dfc2cd9f1b5a9b77a55bc17313f72b8d5d6",
            "69601e45fcd1e497e92ba1972afbcea05dc31f84d73cddc3404bbb574ec102fb",
        ),
        (
            "pos-3",
            "62058ec1522d66f6a86a6f92c58783fb2dc088b2985bdcfbb61e760dffe9f973",
            "f830a7e9d95bc8c281b26baa060eb45d48faf2e5d9db40e9e66a67d3cbca5994",
        ),
        (
            "pos-4",
            "f895e923f375727261a8ce1c2185c67ce8edd0f1ffdad02ade26b4f8cda57e73",
            "0ac488eb6c59ec5d40a5f652ebf0b787b4fed0e282d3da050d69aab2f1479189",
        ),
    ];
    for (channel, (name, static_sha, dynamic_sha)) in anchors.into_iter().enumerate() {
        let control = DynamicControl::anchor(channel);
        for (downmix, label, expected) in [
            (Static, "static", static_sha),
            (Dynamic, "simple", dynamic_sha),
        ] {
            let path = format!("anchors/{name}-{label}.ac4");
            verify(
                &path,
                &control.frames(downmix, ObjectTrim::Default, &mdct)?,
                expected,
            )?;
            assert_eq!(
                control.library_frames(downmix, &mdct)?,
                control.frames(downmix, ObjectTrim::Disabled, &mdct)?,
                "{path}"
            );
        }
    }
    let timing = [
        (
            "23552-always",
            23552,
            false,
            "bbd4fc2ee549920e7c5077a5dcafd5160a6ca1fab2b5806085622b2d1f7b2555",
            "fb8cc52355ff959ad4475ed3cc716ca31198fe9e8502403f119e295c67b9db6b",
        ),
        (
            "23552-step",
            23552,
            true,
            "5027a1f3b51e96ac7baaa75fb4a46d5d782a6826a76569b938262771af5fdca5",
            "b74da924e5372b8d1bb4652a5245b0ca873665a6e3b64ce37b6ab7f8bfd4ca98",
        ),
        (
            "23744-always",
            23744,
            false,
            "3bc5b0c69dbe1caa299eae140068689f5e1695970f984c52bc51f60186aa4713",
            "1a81283f0f90e7502d3964bc791df3a47fe98f4e94a46325f34ef9afb4ea0e00",
        ),
        (
            "23744-step",
            23744,
            true,
            "3481c4e3f392bc1b1078c2eda9c8934df27f555af96b4c13233086f7e4154bcf",
            "6b15ced1a33f64303a49e3fc3c46dc703f00e2e3528bfa0a26de65435b2c130a",
        ),
    ];
    for (name, sample, step, static_sha, dynamic_sha) in timing {
        let control = DynamicControl {
            channel: 2,
            sample,
            step,
            zero_high: true,
            frame12: Frame12::Independent,
            aspx: None,
        };
        for (downmix, label, expected) in [
            (Static, "static", static_sha),
            (Dynamic, "simple", dynamic_sha),
        ] {
            let frames = control.library_frames(downmix, &mdct)?;
            verify(&format!("timing/{name}-{label}.ac4"), &frames, expected)?;
            assert_eq!(
                frames,
                control.frames(downmix, ObjectTrim::Disabled, &mdct)?
            );
        }
    }
    let dependent = |frame12| DynamicControl {
        frame12,
        ..DynamicControl::anchor(2)
    };
    let shared = dependent(Frame12::Shared).frames(Dynamic, ObjectTrim::Default, &mdct)?;
    let local = dependent(Frame12::CoreLocal).frames(Dynamic, ObjectTrim::Default, &mdct)?;
    verify(
        "oamd/shared-frame.ac4",
        &shared,
        "6f921753b01b6393b82de5d0c8769979eba00b65fa35adbcdf12af83e39a9e57",
    )?;
    verify(
        "oamd/core-local-frame.ac4",
        &local,
        "4dc04488ed302db40123c1dc16961cb513a585710ba57c4f8a2656ac82464ab0",
    )?;
    // 负对照只在依赖帧的核心首块上不同。
    for (k, (a, b)) in shared.iter().zip(&local).enumerate() {
        assert_eq!(a == b, k != usize::from(SWITCH_FRAME), "frame {k}");
    }
    assert_eq!(
        dependent(Frame12::Shared).library_frames(Dynamic, &mdct)?,
        dependent(Frame12::Shared).frames(Dynamic, ObjectTrim::Disabled, &mdct)?
    );
    // 动态 A-SPX 对照，五路共用一组索引。时序对照用信号 0、噪声 29，与 SIMPLE 版本共用置零后的核心谱；
    // 高频包络对照取五锚点的中置底稿，只把信号索引从 0 改为 32，噪声均为 12。
    let aspx_timing = [
        (
            "23552-always",
            23552,
            false,
            "db784372f62fa8758341a243c8df095fc936149684a9169e33fc190355bb590c",
        ),
        (
            "23552-step",
            23552,
            true,
            "5cd6ded7385778804da05fa7d53bea8009bb63ceb9a532237438bf49d58e32b5",
        ),
        (
            "23744-always",
            23744,
            false,
            "f8eac8402206ee0b2ffcc9bb37bc50c32b796401545f150208be372bc7fad35f",
        ),
        (
            "23744-step",
            23744,
            true,
            "a53f9b9f4bbee2e7ed544ecbd6cd0e0f327f4b53cf01c2f97bc3de96692138b8",
        ),
    ];
    for (name, sample, step, expected) in aspx_timing {
        let control = DynamicControl {
            channel: 2,
            sample,
            step,
            zero_high: true,
            frame12: Frame12::Independent,
            aspx: Some(AspxEnvelope::new(0, 29)?),
        };
        let frames = control.library_frames(Dynamic, &mdct)?;
        verify(&format!("timing/{name}-aspx.ac4"), &frames, expected)?;
        assert_eq!(
            frames,
            control.frames(Dynamic, ObjectTrim::Disabled, &mdct)?
        );
    }
    for (signal, expected) in [
        (
            0,
            "5f49fc89732fab115634dbc093c2b42b75ee52c477f40e1a6029b395ca69b516",
        ),
        (
            32,
            "af9fe69defe498b6762b4fe1b1f56cbac735b8f12020b5f815a7915511b3951d",
        ),
    ] {
        let control = DynamicControl {
            aspx: Some(AspxEnvelope::new(signal, 12)?),
            ..DynamicControl::anchor(2)
        };
        let path = format!("envelope/env-{signal}-12.ac4");
        verify(
            &path,
            &control.frames(Dynamic, ObjectTrim::Default, &mdct)?,
            expected,
        )?;
        assert_eq!(
            control.library_frames(Dynamic, &mdct)?,
            control.frames(Dynamic, ObjectTrim::Disabled, &mdct)?,
            "{path}"
        );
    }
    if let Some(dir) = output {
        eprintln!("dynamic core controls: {}", dir.keep().display());
    }
    Ok(())
}
