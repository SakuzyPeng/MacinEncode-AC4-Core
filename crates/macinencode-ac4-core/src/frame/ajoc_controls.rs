//! 重建 ADR-0007、0008 已由 DRP 解码的九条受控码流。核心只有中置发声，矩阵系数由用例指定。
//! 固定字段见 `TS103190-2:v1.3.1:6.2.1.9`、`6.2.3.4`、`6.2.5`。
use super::*;
use crate::ajoc::{
    AJOC_NUM_BANDS, AjocDiffCoding, AjocMatrix, AjocQuantization, write_ajoc_huff_data,
};
use crate::mdct::{LONG_BLOCK_LINES, LONG_BLOCK_WINDOW, LongFrameMdct};
use crate::oamd::{
    OamdBlock, ObjectGain, ObjectPosition, ObjectProperties, write_object_info_block,
    write_timing_data,
};
use sha2::{Digest, Sha256};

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

    fn stream(self, mdct: &LongFrameMdct) -> Result<Vec<u8>> {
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
            write_object_info_block(&mut audio, centre, !dependent)?;
            audio.byte_align();

            let mut sub = BitWriter::new(8192)?;
            sub.write_bits(whole_bytes(&audio) as u64, 15)?;
            sub.write_bool(false)?; // b_more_bits
            sub.append(&audio)?;
            write_metadata(&mut sub)?;
            sub.byte_align();
            stream.extend(sync_frame(k, !dependent, &sub.finish()?)?);
        }
        Ok(stream)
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

fn write_centre_core(w: &mut BitWriter, centre: &LongFrameSpectrum) -> Result<()> {
    let silent = LongFrameSpectrum::zero(136);
    w.write_bits(0, 3)?; // 5_X_codec_mode = SIMPLE，核心 5.0 没有 LFE
    write_five_fullband_channels(w, [&silent, &silent, centre, &silent, &silent])
}

fn sync_frame(k: u16, independent: bool, audio_substream: &[u8]) -> Result<Vec<u8>> {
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
    w.write_bits(0b011100, 6)?; // no LFE, static downmix, common data present, common data 100
    w.write_bits(0, 4)?; // n_fullband_upmix_signals_minus1
    w.write_bool(true)?; // b_dyn_objects_only
    w.write_bits(0, 2)?; // b_sf_multiplier, b_bitrate_info
    w.write_bool(independent)?; // b_audio_ndot
    w.write_bits(0, 3)?; // substream_index, b_content_type
    // ADR-0008 的附加 presentation 位和对齐填充全为零，三个字节与 5.1 对照相同。
    let presentation = presentation_substream(Layout::FiveOne, 64)?;
    write_substream_index_table(&mut w, &[audio_substream.len(), presentation.len()])?;
    w.byte_align();
    w.write_bytes(audio_substream)?;
    w.write_bytes(&presentation)?;
    crate::write_sync_frame(&w.finish()?)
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
    for (name, control, expected) in cases {
        let stream = control.stream(&mdct)?;
        assert_eq!(format!("{:x}", Sha256::digest(&stream)), expected, "{name}");
        if let Some(dir) = &output {
            std::fs::write(dir.path().join(name), stream)?;
        }
    }
    if let Some(dir) = output {
        eprintln!("A-JOC controls: {}", dir.keep().display());
    }
    Ok(())
}
