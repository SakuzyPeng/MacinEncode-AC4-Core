//! ADR-0018 M8-6 的字节统计：在 M6 码率探针的 noise15 之后逐个补入 5 个粉噪对象，按 ADR-0012 探针的口径比较 15–20 个
//! 上混对象的平均比例因子偏移、核心与 dry 码字、帧尾填充和实际帧长。有无 LFE、23 与 7 带、两种跨帧写法各测一次，
//! 恒定码率超出帧预算时记下错误。给出 ICLForge seek 驱动时，核心长度取自其逐帧字段位置。
use std::io::{BufWriter, Write};
use std::num::{NonZeroU32, NonZeroUsize};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};

use macinencode_ac4_core::ajoc_encoder::PARAMETER_WINDOW_OFFSET;
use macinencode_ac4_core::{
    AjocBands, AjocDownmix, AjocParameterCoding, ConstantBitRate, Error, FrameDependency,
    GainRamps, M3Config, M3Encoder, MdCompat, ObjectMetadata, RateControl, RoomPosition, Timeline,
};

/// 粉噪的采样数与 M6 探针的循环移位步长。
const PINK_SAMPLES: usize = 196_608;
const SHIFT: usize = 13_107;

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

fn fixed(x: f64, y: f64) -> ObjectMetadata {
    ObjectMetadata {
        position: Timeline::fixed(RoomPosition { x, y, z: 0.0 }),
        gain_db: Timeline::fixed(0.0),
    }
}

/// M6 探针的 noise15 场景：每个对象一个文件、一个位置，增益 0 dB。
fn noise15(inputs_dir: &Path) -> (Vec<ObjectMetadata>, Vec<Vec<f32>>) {
    let mut objects = Vec::new();
    let mut inputs = Vec::new();
    for line in std::fs::read_to_string(inputs_dir.join("noise15.txt"))
        .unwrap()
        .lines()
    {
        let words: Vec<_> = line.split_whitespace().collect();
        match words.as_slice() {
            ["object", file] => {
                inputs.push(read_f32(&inputs_dir.join(file)));
                objects.push(fixed(0.0, 1.0));
            }
            ["position", x, y, z] => {
                assert_eq!(value(z), 0.0);
                *objects.last_mut().unwrap() = fixed(value(x), value(y));
            }
            ["gain", db] => assert_eq!(value(db), 0.0),
            [] => {}
            other => panic!("unexpected {other:?}"),
        }
    }
    assert_eq!(objects.len(), 15);
    (objects, inputs)
}

/// ADR-0018 第 6 条补入的 5 个对象：第 j 个把 pink-0 循环左移 `SHIFT / 2 + j × SHIFT` 个采样，落在 noise15 各对象的
/// 移位之间。位置取标准精度网格上 noise15 未用的点，与库内测试的 `pink_objects_twenty` 相同。
fn extra_objects(inputs_dir: &Path) -> (Vec<ObjectMetadata>, Vec<Vec<f32>>) {
    let pink = read_f32(&inputs_dir.join("pink-0.wav"));
    assert_eq!(pink.len(), PINK_SAMPLES);
    let edge = 15.0 / 31.0;
    [
        (-edge, -1.0),
        (edge, -1.0),
        (-1.0, -edge),
        (1.0, -edge),
        (0.0, edge),
    ]
    .into_iter()
    .enumerate()
    .map(|(j, (x, y))| {
        let start = SHIFT / 2 + j * SHIFT;
        let rotated = pink[start..].iter().chain(&pink[..start]).copied().collect();
        (fixed(x, y), rotated)
    })
    .unzip()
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

/// 一组编码设置，均为恒定码率、稠密矩阵、细量化、一个数据点、不写去相关器、不平滑。
#[derive(Clone, Copy)]
struct Job {
    objects: usize,
    lfe: bool,
    kbps: u32,
    dependency: (&'static str, u32, bool, bool),
    bands: usize,
}

/// 编码一组设置，返回 CSV 的一行。
fn measure(
    job: Job,
    objects: &[ObjectMetadata],
    inputs: &[Vec<f32>],
    lfe_input: &[f32],
    seek: Option<&Path>,
) -> String {
    let Job {
        objects: count,
        lfe,
        kbps,
        dependency: (label, interval, time, reuse),
        bands,
    } = job;
    let config = M3Config {
        downmix: AjocDownmix::Dynamic,
        aspx: false,
        lfe,
        scale_factor: 160,
        frame_limit_bytes: 16_384,
        gain_ramps: GainRamps::Reject,
        rate: RateControl::Constant(ConstantBitRate::new(kbps * 1000).unwrap()),
        parameters: AjocParameterCoding {
            bands: AjocBands::new(bands).unwrap().into(),
            ..AjocParameterCoding::DENSE
        },
        dependency: FrameDependency {
            iframe_interval: NonZeroU32::new(interval).unwrap(),
            time_differential: time,
            oamd_reuse: reuse,
        },
        md_compat: MdCompat::Minimum,
    };
    let prefix = format!("{count},{lfe},{kbps},{label},{bands}");
    let mut encoder = M3Encoder::new(config, &objects[..count]).unwrap();
    let mut pieces: Vec<&[f32]> = inputs[..count].iter().map(Vec::as_slice).collect();
    if lfe {
        pieces.push(lfe_input);
    }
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
    assert!(record.wet_bits.iter().all(|&bits| bits == 0), "{prefix}");
    assert!(record.smoothed_bands.iter().all(|&bands| bands == 0), "{prefix}");
    assert!(record.reduced_objects.iter().all(|&count| count == 0), "{prefix}");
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
    format!(
        "{prefix},{},{},{},{:.2},{raised},{},{:.1},{:.1},{:.1},{:.1},{},",
        record.md_compat,
        frames.len(),
        record.iframes.len(),
        offsets / n,
        core.map_or(String::new(), |bits| format!(
            "{:.1}",
            bits as f64 / 8.0 / n
        )),
        dry as f64 / 8.0 / n,
        fill as f64 / n,
        (total - fill) as f64 / n,
        total as f64 / n,
        record.gain_deviations.len()
    )
}

fn main() {
    let mut args = std::env::args_os().skip(1);
    let inputs_dir = args.next().expect("INPUTS");
    let seek = args.next();
    assert!(args.next().is_none(), "usage: measure INPUTS [SEEK_DRIVER]");
    let inputs_dir = Path::new(&inputs_dir);
    let (mut objects, mut inputs) = noise15(inputs_dir);
    let (extra, extra_inputs) = extra_objects(inputs_dir);
    objects.extend(extra);
    inputs.extend(extra_inputs);
    let lfe_input = read_f32(&inputs_dir.join("lfe-60.wav"));
    assert!(inputs.iter().all(|input| input.len() == PINK_SAMPLES));
    assert_eq!(lfe_input.len(), PINK_SAMPLES);
    let mut jobs = Vec::new();
    for objects in 15..=20 {
        for lfe in [false, true] {
            for kbps in [128, 256, 768, 1500] {
                for dependency in [("none", 1, false, false), ("n24+td+reuse", 24, true, true)] {
                    for bands in [23, 7] {
                        jobs.push(Job {
                            objects,
                            lfe,
                            kbps,
                            dependency,
                            bands,
                        });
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
                    rows[index]
                        .set(measure(job, &objects, &inputs, &lfe_input, seek))
                        .unwrap();
                }
            });
        }
    });
    println!(
        "objects,lfe,rate_kbps,dependency,bands,md_compat,frames,iframes,mean_offset,raised_frames,\
         core_bytes,dry_bytes,fill_bytes,payload_bytes,total_bytes,gain_deviations,error"
    );
    for row in rows {
        println!("{}", row.into_inner().unwrap());
    }
}
