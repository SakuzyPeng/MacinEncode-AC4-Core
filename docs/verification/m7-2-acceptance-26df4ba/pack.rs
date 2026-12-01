//! 将验收机重建的同核心绝对参数帧封装为 MP4，沿用原节目的编辑窗口。
#![forbid(unsafe_code)]

use std::error::Error;
use std::io::{self, Read, Write};

use macinencode_ac4_core::{AjocDownmix, EditWindow, M1_DELAY, RateControl, write_ajoc_mp4};

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let [count, lfe, samples] = args.as_slice() else {
        return Err("usage: pack OBJECTS true|false INPUT_SAMPLES".into());
    };
    let mut bytes = Vec::new();
    io::stdin().read_to_end(&mut bytes)?;
    let mut input = bytes.as_slice();
    let mut frames = Vec::new();
    while !input.is_empty() {
        let (len, rest) = input.split_first_chunk::<4>().ok_or("short size")?;
        let (frame, rest) = rest
            .split_at_checked(usize::try_from(u32::from_le_bytes(*len))?)
            .ok_or("short frame")?;
        frames.push(frame);
        input = rest;
    }
    let edit = EditWindow {
        delay: M1_DELAY,
        samples: samples.parse()?,
    };
    let mp4 = write_ajoc_mp4(
        &frames,
        edit,
        AjocDownmix::Dynamic,
        count.parse()?,
        lfe.parse()?,
        RateControl::Fixed,
    )?;
    io::stdout().lock().write_all(&mp4)?;
    Ok(())
}
