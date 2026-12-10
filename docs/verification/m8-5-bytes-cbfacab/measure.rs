//! ADR-0017 M8-5 的字节统计：在 M6 码率探针的 noise15、noise5 上，按 ADR-0012 探针的口径比较各平滑强度下的平均
//! 比例因子偏移、核心、dry 与 wet 码字、帧尾填充和沿用前值的参数带数，23、7 带、两种量化、一个与两个数据点各测一次，
//! 一个数据点另测一路去相关器。恒定码率超出帧预算时记下错误。给出 ICLForge seek 驱动时，核心长度取自其逐帧字段位置。
use std::io::{BufWriter, Write};
use std::num::{NonZeroU32, NonZeroUsize};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};

use macinencode_ac4_core::ajoc_encoder::PARAMETER_WINDOW_OFFSET;
use macinencode_ac4_core::{
    AjocBands, AjocDataPoints, AjocDownmix, AjocParameterCoding, AjocQuantization, ConstantBitRate,
    Error, FrameDependency, GainRamps, M3Config, M3Encoder, ObjectMetadata, RateControl,
    RoomPosition, Timeline,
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

/// M6 seek 驱动逐帧交叉检查连续读与从实际入口冷启。两个字段的位置均从 raw 帧首按位计。
fn core_bits(seek: &Path, frames: &[Vec<u8>], iframes: &[u64]) -> usize {
    let mut child = Command::new(seek)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("启动 ICLForge seek 驱动");
    let stdin = child.stdin.take().expect("驱动输入");
    let trace = std::thread::scope(|scope| {
        let writer = scope.spawn(move || -> std::io::Result<()> {
            let mut pipe = BufWriter::new(stdin);
            for (index, frame) in frames.iter().enumerate() {
                let entry = iframes.binary_search(&(index as u64)).is_ok();
                pipe.write_all(&[u8::from(entry)])?;
                pipe.write_all(&u32::try_from(frame.len()).unwrap().to_le_bytes())?;
                pipe.write_all(frame)?;
            }
            pipe.flush()
        });
        let trace = child.wait_with_output().expect("读取字段位置");
        assert!(
            trace.status.success(),
            "ICLForge seek 驱动退出 {}",
            trace.status
        );
        writer.join().unwrap().expect("提交全部帧");
        String::from_utf8(trace.stdout).expect("字段文本")
    });
    let mut start = None;
    let mut lengths = Vec::with_capacity(frames.len());
    for line in trace.lines() {
        let mut fields = line.split_whitespace();
        match (fields.next(), fields.next(), fields.last()) {
            (Some("H"), Some(index), _) => {
                assert_eq!(index.parse::<usize>().unwrap(), lengths.len());
                assert!(start.is_none());
            }
            (Some("F"), Some(bit), Some("b_some_signals_inactive")) => {
                assert!(start.replace(bit.parse::<usize>().unwrap()).is_none());
            }
            (Some("F"), Some(bit), Some("b_dmx_timing")) => {
                let end = bit.parse::<usize>().unwrap();
                lengths.push(
                    end.checked_sub(start.take().expect("核心起点"))
                        .expect("核心长度"),
                );
            }
            _ => {}
        }
    }
    assert!(start.is_none());
    assert_eq!(lengths.len(), frames.len());
    lengths.iter().sum()
}

/// 一组编码设置，均为恒定码率。
#[derive(Clone, Copy)]
struct Job {
    scene: usize,
    kbps: u32,
    dependency: (&'static str, u32, bool, bool),
    bands: usize,
    quantization: (&'static str, AjocQuantization),
    points: (&'static str, AjocDataPoints),
    decorrelators: u8,
    smoothing: u8,
}

/// 编码一组设置，返回 CSV 的一行。
fn measure(
    job: Job,
    scenes: &[(&str, &[ObjectMetadata], &[Vec<f32>])],
    seek: Option<&Path>,
) -> String {
    let (name, objects, inputs) = scenes[job.scene];
    let Job {
        kbps,
        dependency: (label, interval, time, reuse),
        bands,
        quantization: (quant_label, quantization),
        points: (points_label, data_points),
        decorrelators,
        smoothing,
        ..
    } = job;
    let config = M3Config {
        downmix: AjocDownmix::Dynamic,
        aspx: false,
        lfe: false,
        scale_factor: 160,
        frame_limit_bytes: 16_384,
        gain_ramps: GainRamps::Reject,
        rate: RateControl::Constant(ConstantBitRate::new(kbps * 1000).unwrap()),
        parameters: AjocParameterCoding {
            bands: AjocBands::new(bands).unwrap().into(),
            quantization,
            data_points,
            decorrelators,
            smoothing,
            ..AjocParameterCoding::DENSE
        },
        dependency: FrameDependency {
            iframe_interval: NonZeroU32::new(interval).unwrap(),
            time_differential: time,
            oamd_reuse: reuse,
        },
    };
    let prefix = format!(
        "{name},{kbps},{label},{bands},{quant_label},{points_label},{decorrelators},{smoothing}"
    );
    let mut encoder = M3Encoder::new(config, objects).unwrap();
    let pieces: Vec<&[f32]> = inputs.iter().map(Vec::as_slice).collect();
    let result = encoder.push(&pieces).and_then(|mut frames| {
        let (tail, record) = encoder.finish()?;
        frames.extend(tail);
        Ok((frames, record))
    });
    let (frames, record) = match result {
        Ok(done) => done,
        Err(error @ Error::ConstantRateBudgetExceeded { .. }) => {
            return format!("{prefix},,,,,,,,,,,,\"{error}\"");
        }
        Err(error) => panic!("{prefix}: {error}"),
    };
    assert_eq!(record.parameter_window_start, PARAMETER_WINDOW_OFFSET);
    let core = seek.map(|seek| core_bits(seek, &frames, &record.iframes));
    let n = frames.len() as f64;
    let total: usize = frames.iter().map(Vec::len).sum();
    let offsets: f64 = record
        .constant_rate
        .iter()
        .map(|f| f64::from(f.scale_factor_offset))
        .sum();
    let raised = record
        .constant_rate
        .iter()
        .filter(|f| f.scale_factor_offset > 0)
        .count();
    let fill: usize = record.constant_rate.iter().map(|f| f.fill_bytes).sum();
    let dry: usize = record.dry_bits.iter().sum();
    let wet: usize = record.wet_bits.iter().sum();
    let smoothed: usize = record.smoothed_bands.iter().sum();
    assert!(smoothing > 0 || smoothed == 0, "{prefix}");
    assert!(decorrelators > 0 || wet == 0, "{prefix}");
    assert!(record.reduced_objects.iter().all(|&count| count == 0), "{prefix}");
    format!(
        "{prefix},{},{},{:.2},{raised},{},{:.1},{:.1},{smoothed},{:.1},{:.1},{},",
        frames.len(),
        record.iframes.len(),
        offsets / n,
        core.map_or(String::new(), |bits| format!(
            "{:.1}",
            bits as f64 / 8.0 / n
        )),
        dry as f64 / 8.0 / n,
        wet as f64 / 8.0 / n,
        fill as f64 / n,
        total as f64 / n,
        record.gain_deviations.len()
    )
}

fn main() {
    let mut args = std::env::args_os().skip(1);
    let inputs_dir = args.next().expect("INPUTS");
    let seek = args.next();
    assert!(args.next().is_none(), "usage: measure INPUTS [SEEK_DRIVER]");
    let (noise15, noise15_inputs) = scene(&Path::new(&inputs_dir).join("noise15.txt"));
    let (noise5, noise5_inputs) = scene(&Path::new(&inputs_dir).join("noise5.txt"));
    let scenes: [(&str, &[ObjectMetadata], &[Vec<f32>]); 2] = [
        ("noise15", &noise15, &noise15_inputs),
        ("noise5", &noise5, &noise5_inputs),
    ];
    let mut jobs = Vec::new();
    for scene in 0..scenes.len() {
        for kbps in [128, 256, 768, 1500] {
            for dependency in [("none", 1, false, false), ("n24+td+reuse", 24, true, true)] {
                for bands in [23, 7] {
                    for quantization in [
                        ("fine", AjocQuantization::Fine),
                        ("coarse", AjocQuantization::Coarse),
                    ] {
                        // 去相关器只测一个数据点。
                        for (points, decorrelators) in [
                            (("one", AjocDataPoints::One), 0),
                            (("two", AjocDataPoints::Two), 0),
                            (("one", AjocDataPoints::One), 1),
                        ] {
                            for smoothing in [0, 1, 3, 7, 15] {
                                jobs.push(Job {
                                    scene,
                                    kbps,
                                    dependency,
                                    bands,
                                    quantization,
                                    points,
                                    decorrelators,
                                    smoothing,
                                });
                            }
                        }
                    }
                }
            }
        }
    }
    // 各组设置相互独立，并行编码后按上面的顺序输出，结果与线程数无关。
    let next = AtomicUsize::new(0);
    let rows: Vec<OnceLock<String>> = jobs.iter().map(|_| OnceLock::new()).collect();
    let workers = std::thread::available_parallelism().map_or(1, NonZeroUsize::get);
    let seek = seek.as_deref().map(Path::new);
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                loop {
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    let Some(&job) = jobs.get(index) else {
                        break;
                    };
                    rows[index].set(measure(job, &scenes, seek)).unwrap();
                }
            });
        }
    });
    println!(
        "scene,rate_kbps,dependency,bands,quantization,points,decorrelators,smoothing,frames,\
         iframes,mean_offset,raised_frames,core_bytes,dry_bytes,wet_bytes,smoothed_band_points,\
         fill_bytes,total_bytes,gain_deviations,error"
    );
    for row in rows {
        println!("{}", row.into_inner().unwrap());
    }
}
