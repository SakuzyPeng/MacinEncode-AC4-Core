//! ADR-0012 M7-2 的字节统计：在 M6 码率探针的 noise15、noise5 上，按 ADR-0012 探针的口径比较各跨帧写法的
//! 平均比例因子偏移、dry 码字和帧尾填充。只调用公开 API；用法见同目录的 README。
use std::num::NonZeroU32;
use std::path::Path;

use macinencode_ac4_core::{
    AjocDownmix, AjocParameterCoding, ConstantBitRate, FrameDependency, GainRamps, M3Config,
    M3Encoder, ObjectMetadata, RateControl, RoomPosition, Timeline,
};

fn read_f32(path: &Path) -> Vec<f32> {
    let data = std::fs::read(path).unwrap();
    let mut offset = 12;
    while offset + 8 <= data.len() {
        let tag = &data[offset..offset + 4];
        let size = u32::from_le_bytes(data[offset + 4..offset + 8].try_into().unwrap()) as usize;
        let body = &data[offset + 8..offset + 8 + size];
        if tag == b"data" {
            return body
                .chunks_exact(4)
                .map(|b| f32::from_le_bytes(b.try_into().unwrap()))
                .collect();
        }
        offset += 8 + size + (size & 1);
    }
    panic!("no data chunk in {path:?}");
}

fn value(text: &str) -> f64 {
    match text.split_once('/') {
        Some((a, b)) => a.parse::<f64>().unwrap() / b.parse::<f64>().unwrap(),
        None => text.parse().unwrap(),
    }
}

fn scene(path: &Path) -> (Vec<ObjectMetadata>, Vec<Vec<f32>>) {
    let dir = path.parent().unwrap();
    let mut objects = Vec::new();
    let mut inputs = Vec::new();
    for line in std::fs::read_to_string(path).unwrap().lines() {
        let words: Vec<_> = line.split_whitespace().collect();
        match words.as_slice() {
            ["object", file] => {
                inputs.push(read_f32(&dir.join(file)));
                objects.push(ObjectMetadata {
                    position: Timeline::fixed(RoomPosition {
                        x: 0.0,
                        y: 1.0,
                        z: 0.0,
                    }),
                    gain_db: Timeline::fixed(0.0),
                });
            }
            ["position", x, y, z] => {
                objects.last_mut().unwrap().position = Timeline::fixed(RoomPosition {
                    x: value(x),
                    y: value(y),
                    z: value(z),
                });
            }
            ["gain", db] => objects.last_mut().unwrap().gain_db = Timeline::fixed(value(db)),
            [] => {}
            other => panic!("unexpected {other:?}"),
        }
    }
    (objects, inputs)
}

fn main() {
    let inputs_dir = std::env::args().nth(1).expect("INPUTS");
    let configs: [(&str, u32, bool, bool); 5] = [
        ("none", 1, false, false),
        ("n24", 24, false, false),
        ("n24+td", 24, true, false),
        ("n24+reuse", 24, false, true),
        ("n24+td+reuse", 24, true, true),
    ];
    println!("scene,rate_kbps,config,frames,iframes,mean_offset,dry_bytes,fill_bytes,total_bytes");
    for name in ["noise15", "noise5"] {
        let (objects, inputs) = scene(&Path::new(&inputs_dir).join(format!("{name}.txt")));
        for kbps in [0_u32, 128, 256, 768, 1500] {
            for (label, interval, time, reuse) in configs {
                let config = M3Config {
                    downmix: AjocDownmix::Dynamic,
                    aspx: false,
                    lfe: false,
                    scale_factor: 160,
                    frame_limit_bytes: 16_384,
                    gain_ramps: GainRamps::Reject,
                    rate: if kbps == 0 {
                        RateControl::Fixed
                    } else {
                        RateControl::Constant(ConstantBitRate::new(kbps * 1000).unwrap())
                    },
                    parameters: AjocParameterCoding::DENSE,
                    dependency: FrameDependency {
                        iframe_interval: NonZeroU32::new(interval).unwrap(),
                        time_differential: time,
                        oamd_reuse: reuse,
                    },
                };
                let mut encoder = M3Encoder::new(config, &objects).unwrap();
                let pieces: Vec<&[f32]> = inputs.iter().map(Vec::as_slice).collect();
                let result = encoder.push(&pieces).and_then(|mut frames| {
                    let (tail, record) = encoder.finish()?;
                    frames.extend(tail);
                    Ok((frames, record))
                });
                let (frames, record) = match result {
                    Ok(done) => done,
                    Err(error) => {
                        println!("{name},{kbps},{label},error: {error}");
                        continue;
                    }
                };
                let n = frames.len() as f64;
                let total: usize = frames.iter().map(Vec::len).sum();
                let offsets: f64 = record
                    .constant_rate
                    .iter()
                    .map(|f| f64::from(f.scale_factor_offset))
                    .sum();
                let fill: usize = record.constant_rate.iter().map(|f| f.fill_bytes).sum();
                let dry: usize = record.dry_bits.iter().sum();
                println!(
                    "{name},{kbps},{label},{},{},{:.2},{:.1},{:.1},{:.1}",
                    frames.len(),
                    record.iframes.len(),
                    offsets / n,
                    dry as f64 / 8.0 / n,
                    fill as f64 / n,
                    total as f64 / n
                );
            }
        }
    }
}
