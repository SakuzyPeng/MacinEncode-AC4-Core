//! ADR-0010 第 6 条的帧率索引 13 对照。输入配方来自时序记录归档中的 vectors.py。

use super::*;
use crate::asf::tests::timing_probe_spectrum;
use crate::aspx_estimate::CROSSOVER_LINE;
use crate::lfe::lfe_lines;

const FRAMES: usize = 191;
const SCALE: u8 = 126;
const GATE_FRAMES: [u16; 7] = [27, 43, 59, 75, 91, 107, 123];
// 两个对齐脉冲和七个门控脉冲，均在中置输入上。
const IMPULSES: [usize; 9] = [
    12_288, 54_080, 86_912, 119_744, 152_576, 185_408, 218_240, 251_072, 271_552,
];

/// 中置和 LFE 共享高斯和多音。只有中置另含宽带脉冲，脉冲所在长窗与低频段互不重叠。
fn timing_spectra() -> Result<Vec<(LongFrameSpectrum, LongFrameSpectrum)>> {
    let mut padded = vec![0.0; (FRAMES + 1) * LONG_BLOCK_LINES];
    let pcm = padded.get_mut(LONG_BLOCK_LINES..).expect("保留一帧前置零");
    for &sample in &IMPULSES {
        *pcm.get_mut(sample).expect("脉冲在节目内") = 16_384.0;
    }
    let gaussian = pcm.get_mut(30_720 - 889..=30_720 + 889).expect("高斯范围");
    for (slot, delta) in gaussian.iter_mut().zip(-889..=889) {
        let x = f64::from(delta) / 127.0;
        *slot = 16_384.0 * libm::exp(-0.5 * x * x);
    }

    // 四条正弦自各自的初相开始，首尾各有 0.15 秒 sin² 渐变。
    const TONE_SAMPLES: u32 = 91_200;
    const TONE_START: usize = 279_744;
    let tone = pcm.get_mut(TONE_START..).expect("多音起点在节目内");
    for (slot, n) in tone.iter_mut().zip(0..TONE_SAMPLES) {
        let time = f64::from(n) / 48_000.0;
        let end = f64::from(TONE_SAMPLES - 1) / 48_000.0;
        let ramp = (time.min(end - time) / 0.15).min(1.0);
        let fade = libm::sin(core::f64::consts::FRAC_PI_2 * ramp);
        let tones: f64 = [(20.0, 0.2), (60.0, 0.35), (120.0, 0.7), (200.0, 0.1)]
            .iter()
            .map(|&(hz, phase)| 2000.0 * libm::sin(core::f64::consts::TAU * hz * time + phase))
            .sum();
        *slot = fade * fade * tones;
    }

    let mdct = LongFrameMdct::new();
    padded
        .windows(LONG_BLOCK_WINDOW)
        .step_by(LONG_BLOCK_LINES)
        .enumerate()
        .map(|(k, window)| {
            let zero = LongFrameSpectrum::zero(SCALE);
            if window.iter().all(|&x| x == 0.0) {
                return Ok((zero.clone(), zero));
            }
            let start = k.saturating_mul(LONG_BLOCK_LINES);
            let range = start..start.saturating_add(LONG_BLOCK_WINDOW);
            let pulse = IMPULSES
                .iter()
                .any(|n| range.contains(&n.saturating_add(LONG_BLOCK_LINES)));
            let cutoff = if pulse { CROSSOVER_LINE } else { lfe_lines() };
            let mut lines = mdct.forward(window.try_into().expect("完整长窗"));
            lines.get_mut(cutoff..).expect("频带上沿在窗内").fill(0.0);
            let centre = timing_probe_spectrum(&lines, SCALE)?;
            let lfe = if pulse { zero } else { centre.clone() };
            Ok((centre, lfe))
        })
        .collect()
}

/// 历史 LFE 块用三个比特表示活动、缺省基本信息及缺省 trim。时隙 1 起点只用于历史 step 探针。
fn historical_frame(
    counter: SequenceCounter,
    core: DynamicCore<'_>,
    dry: &[AjocDryRow],
    upmix: &OamdFrame,
    start_slot: u8,
) -> Result<Vec<u8>> {
    let downmix = dynamic_core_oamd(crate::frame::AjocCoreLayout::Five)?;
    let content = AjocContent {
        core: core.spectra,
        core_oamd: Some(&downmix),
        dry: AjocDryMatrix::dense(dry),
        oamd: upmix,
        iframe: true,
        aspx: core.aspx.map(|envelopes| AspxCore {
            envelopes,
            settings: &M4_2_ASPX_SETTINGS,
        }),
        lfe: core.lfe,
        links: FrameLinks::NONE,
    };
    let layout = Layout::Ajoc {
        downmix: AjocDownmix::Dynamic,
        core_layout: AjocCoreLayout::Five,
        objects: 1,
        independent: true,
        lfe: true,
        md_compat: 1,
    };
    let mut audio = BitWriter::new(8192)?;
    write_audio_data_ajoc(&mut audio, content, start_slot, ObjectTrim::Default)?;
    let substreams = [
        audio_substream_bytes(audio)?,
        presentation_substream(layout, 64)?,
    ];
    assemble(counter, layout, &substreams, 8192, TocRate::Unspecified)
}

fn stream_hash(
    spectra: &[(LongFrameSpectrum, LongFrameSpectrum)],
    aspx: bool,
    step: bool,
    historical_start_slot: Option<u8>,
) -> Result<String> {
    let centre = ObjectProperties {
        gain: ObjectGain::UNITY,
        position: ObjectPosition::new(31, 0, 0)?,
    };
    let upmix = OamdFrame::new(0, vec![OamdBlock::new(0, 0, vec![centre])?])?;
    let envelopes = [AspxEnvelope::new(0, 29)?; AJOC_CORE_CHANNELS];
    let mut hash = Sha256::new();
    let mut counter = SequenceCounter::FIRST;
    for (centre, lfe) in spectra {
        let mut fullband = [SCALE; AJOC_CORE_CHANNELS].map(LongFrameSpectrum::zero);
        fullband[2] = centre.clone();
        let core = DynamicCore {
            spectra: &fullband,
            aspx: aspx.then_some(&envelopes),
            lfe: Some(lfe),
        };
        // step 的七个门控点都在前七帧写零增益，到门控帧恢复。
        let muted = step
            && GATE_FRAMES
                .iter()
                .any(|g| (g.saturating_sub(7)..*g).contains(&counter.value()));
        let index = if muted { 50 } else { 60 };
        let dry = [[[index; AJOC_PARAMETER_BANDS]; AJOC_CORE_CHANNELS]];
        let raw = match historical_start_slot {
            Some(slot) => historical_frame(counter, core, &dry, &upmix, slot)?,
            None => {
                write_dynamic_ajoc_frame(counter, core, AjocDryMatrix::dense(&dry), &upmix, 8192)?
            }
        };
        hash.update(crate::write_sync_frame(&raw)?);
        counter = counter.next();
    }
    Ok(format!("{:x}", hash.finalize()))
}

#[test]
fn reproduces_nine_lfe_timing_streams() -> Result<()> {
    let spectra = timing_spectra()?;
    assert_eq!(spectra.len(), FRAMES);
    // 每行依次为 m4-lfe-frame-timing-e59b2b3.json 的历史值和 m5-lfe-controls-8226468.json 的正式值。
    for (aspx, step, historical, explicit_trim) in [
        (
            false,
            false,
            "45aa4e6b0306187dd5f866d2ffa59b7ebbc8a544da9a09d071915f9fe35ab09d",
            "4f21893c4bca66cffbe950622ab0fc47e0fbb9e80bb7844930d295c233281334",
        ),
        (
            false,
            true,
            "ce703fe8b7c7fcda4b0f110a91bf3f5c87074ba0a48ba0e96bbfdea54bf6c348",
            "2ed13f95b6d35dbcff11b10a83dbd419caf49deeb58659b9a670d9b34f119de3",
        ),
        (
            true,
            false,
            "1ccc1266f1be04d36eda540d00d9241d8d9d1fb1167f9de9f337c9e16dab79df",
            "59893aaf80e074d38464eb8de05d6ad3f7e4e3896fd48d8397ce9f3666ee4bc0",
        ),
        (
            true,
            true,
            "125fedf9710515e3cafb1ce3961b9f9a46b5e78f2dcbbc2d353edb38b85be4ac",
            "7cdce65eacb160321e14720fb9d29936c027129e8d2a3d51a05dc52960937e64",
        ),
    ] {
        assert_eq!(
            stream_hash(&spectra, aspx, step, Some(0))?,
            historical,
            "历史流 aspx={aspx} step={step}"
        );
        assert_eq!(
            stream_hash(&spectra, aspx, step, None)?,
            explicit_trim,
            "正式流 aspx={aspx} step={step}"
        );
    }
    assert_eq!(
        stream_hash(&spectra, true, true, Some(1))?,
        "e72befd56474ff98722c95da47998e64e3e4b3e97d5a3e321c3362ef4dbb7cd8"
    );
    Ok(())
}
