//! 给已编码的带 LFE 动态核心样本设置一条编辑。输入是以 u32le 长度分隔的 raw 帧。
#![forbid(unsafe_code)]

use std::error::Error;
use std::io::{self, Read, Write};

use macinencode_ac4_core::{AjocDownmix, EditWindow, RateControl, write_ajoc_mp4};

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let [objects, delay, samples] = args.as_slice() else {
        return Err("usage: remux FULLBAND_OBJECTS DELAY SAMPLES < packets > track.mp4".into());
    };
    let edit = EditWindow {
        delay: delay.parse()?,
        samples: samples.parse()?,
    };
    let mut data = Vec::new();
    io::stdin().read_to_end(&mut data)?;
    let mut remaining = data.as_slice();
    let mut frames = Vec::new();
    while !remaining.is_empty() {
        let (length, rest) = remaining.split_at_checked(4).ok_or("truncated size")?;
        let size = usize::try_from(u32::from_le_bytes(length.try_into()?))?;
        let (frame, next) = rest.split_at_checked(size).ok_or("truncated raw frame")?;
        frames.push(frame);
        remaining = next;
    }
    let mp4 = write_ajoc_mp4(
        &frames,
        edit,
        AjocDownmix::Dynamic,
        objects.parse()?,
        true,
        RateControl::Fixed,
    )?;
    io::stdout().lock().write_all(&mp4)?;
    Ok(())
}
