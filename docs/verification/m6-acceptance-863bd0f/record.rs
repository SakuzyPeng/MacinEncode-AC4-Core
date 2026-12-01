//! 读取公开编码记录，并把每一帧连同偏移和填充量交给独立验收。first 只测 ADR-0011 指定的首帧。
#![forbid(unsafe_code)]

use std::error::Error;
use std::io::{self, Write};
use std::path::Path;

use macinencode_ac4_core::{
    AjocDownmix, AjocParameterCoding, ConstantBitRate, EditWindow, FrameDependency, M3Config,
    M3Encoder, RateControl, write_ajoc_mp4, write_sync_frame,
};

#[path = "../../../crates/macinencode-ac4-core/examples/support/scene_file.rs"]
mod scene_file;
#[path = "../../../crates/macinencode-ac4-core/examples/support/wav.rs"]
mod wav;

fn run() -> Result<(), Box<dyn Error>> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let [mode, rate, ceiling, scene, rest @ ..] = args.as_slice() else {
        return Err("usage: record simple|aspx BPS CEILING SCENE [FIRST_FRAME_OUTPUT_DIR]".into());
    };
    let aspx = match mode.as_str() {
        "aspx" => true,
        "simple" => false,
        _ => return Err("unknown core mode".into()),
    };
    let path = Path::new(scene);
    let scene = scene_file::parse_scene(&std::fs::read_to_string(path)?)?;
    let rate = RateControl::Constant(ConstantBitRate::new(rate.parse()?)?);
    let config = M3Config {
        downmix: AjocDownmix::Dynamic,
        aspx,
        lfe: scene.lfe.is_some(),
        scale_factor: ceiling.parse()?,
        frame_limit_bytes: 16_384,
        gain_ramps: scene.ramps,
        rate,
        parameters: AjocParameterCoding::DENSE,
        dependency: FrameDependency::NONE,
    };
    let metadata = scene.metadata();
    let mut encoder = M3Encoder::new(config, &metadata)?;
    let inputs = scene_file::ObjectInputs::open(path, &scene)?;
    encoder.check_events_within(inputs.samples())?;
    let mut frames = Vec::new();
    inputs.stream(|slices| {
        frames.extend(encoder.push(slices).map_err(|err| format!("{err:?}"))?);
        Ok(())
    })?;
    if let [directory] = rest {
        let [raw] = frames.as_slice() else {
            return Err("expected one input block".into());
        };
        let directory = Path::new(directory);
        let edit = EditWindow {
            delay: 0,
            samples: 2048,
        };
        let mp4 = write_ajoc_mp4(
            &frames,
            edit,
            config.downmix,
            metadata.len(),
            config.lfe,
            rate,
        )?;
        std::fs::write(directory.join("crop.ac4"), write_sync_frame(raw)?)?;
        std::fs::write(directory.join("crop.mp4"), mp4)?;
        return Ok(());
    }
    if !rest.is_empty() {
        return Err("too many arguments".into());
    }
    let record = encoder.finish_into(&mut frames)?;
    assert_eq!(record.constant_rate.len(), frames.len());
    let mut out = io::BufWriter::new(io::stdout().lock());
    for (frame, step) in frames.iter().zip(record.constant_rate) {
        out.write_all(&[step.scale_factor_offset])?;
        out.write_all(&u32::try_from(step.fill_bytes)?.to_le_bytes())?;
        out.write_all(&u32::try_from(frame.len())?.to_le_bytes())?;
        out.write_all(frame)?;
    }
    out.flush()?;
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
