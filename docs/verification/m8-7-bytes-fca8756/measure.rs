//! ADR-0019 M8-7 的字节统计：按 ADR-0012 探针的口径，比较统一偏移与帧内余量细化两种分配的平均偏移、细化的帧数与
//! 声道次数、dry、帧尾填充和未填充帧长。场景为 M6 码率探针的 noise5、noise15，以及 ADR-0018 第 6 条的 20 个粉噪
//! 对象；SIMPLE 与 A-SPX、有无 LFE、23 与 7 带、两种跨帧写法、四种码率各测一次。每帧请求入口时逐帧核对：两种分配的
//! 统一偏移相同，统一偏移为 0 或不留填充的帧不细化，没有接受细化的帧逐字节相同；另记下细化后填充多于统一偏移的
//! 帧数。给出耗时文件时，另记下同一线程先后编码两种分配所用的线程 CPU 时间。给出 ICLForge seek 驱动时，核心长度
//! 取自其逐帧字段位置。
use std::io::{BufWriter, Write};
use std::num::{NonZeroU32, NonZeroUsize};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};

use macinencode_ac4_core::ajoc_encoder::PARAMETER_WINDOW_OFFSET;
use macinencode_ac4_core::{
    AjocBands, AjocDownmix, AjocParameterCoding, ConstantBitRate, CoreAllocation, Error,
    FrameDependency, GainRamps, M3Config, M3Encoder, M3Record, MdCompat, ObjectMetadata,
    RateControl, RoomPosition, Timeline,
};

/// 粉噪的采样数与 M6 探针的循环移位步长。
const PINK_SAMPLES: usize = 196_608;
const SHIFT: usize = 13_107;

/// `/proc` 中 CPU 时间的单位（`USER_HZ`），Linux 上为 100。
const CLOCK_TICKS: f64 = 100.0;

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

/// M6 探针的场景文件：每个对象一个文件、一个位置，增益 0 dB。
fn probe_scene(inputs_dir: &Path, name: &str) -> (Vec<ObjectMetadata>, Vec<Vec<f32>>) {
    let mut objects = Vec::new();
    let mut inputs = Vec::new();
    for line in std::fs::read_to_string(inputs_dir.join(name))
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
        let rotated = pink[start..]
            .iter()
            .chain(&pink[..start])
            .copied()
            .collect();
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

/// 本线程已用的 CPU 时间（用户态加内核态），单位为秒。
fn thread_cpu_seconds() -> f64 {
    let stat = std::fs::read_to_string("/proc/thread-self/stat").expect("读取线程 CPU 时间");
    // 第 2 个字段是括号中的线程名，可含空格；其后从第 3 个字段起，utime、stime 为第 14、15 个字段。
    let fields: Vec<&str> = stat
        .rsplit_once(')')
        .expect("线程名")
        .1
        .split_whitespace()
        .collect();
    let ticks: u64 = fields[11].parse::<u64>().unwrap() + fields[12].parse::<u64>().unwrap();
    ticks as f64 / CLOCK_TICKS
}

/// 一组编码设置，均为恒定码率、稠密矩阵、细量化、一个数据点、不写去相关器、不平滑。
#[derive(Clone, Copy)]
struct Job {
    scene: &'static str,
    aspx: bool,
    lfe: bool,
    kbps: u32,
    dependency: (&'static str, u32, bool, bool),
    bands: usize,
}

fn config(job: Job, allocation: CoreAllocation) -> M3Config {
    let (_, interval, time, reuse) = job.dependency;
    M3Config {
        downmix: AjocDownmix::Dynamic,
        aspx: job.aspx,
        lfe: job.lfe,
        scale_factor: 160,
        frame_limit_bytes: 16_384,
        gain_ramps: GainRamps::Reject,
        rate: RateControl::Constant(ConstantBitRate::new(job.kbps * 1000).unwrap()),
        allocation,
        parameters: AjocParameterCoding {
            bands: AjocBands::new(job.bands).unwrap().into(),
            ..AjocParameterCoding::DENSE
        },
        dependency: FrameDependency {
            iframe_interval: NonZeroU32::new(interval).unwrap(),
            time_differential: time,
            oamd_reuse: reuse,
        },
        md_compat: MdCompat::Minimum,
    }
}

/// 编码一种分配，返回帧、记录和本线程用去的 CPU 时间。
fn encode(
    config: M3Config,
    objects: &[ObjectMetadata],
    pieces: &[&[f32]],
    timing: bool,
) -> (Result<(Vec<Vec<u8>>, M3Record), Error>, f64) {
    let start = if timing { thread_cpu_seconds() } else { 0.0 };
    let result = M3Encoder::new(config, objects).and_then(|mut encoder| {
        let mut frames = encoder.push(pieces)?;
        let (tail, record) = encoder.finish()?;
        frames.extend(tail);
        Ok((frames, record))
    });
    let seconds = if timing {
        thread_cpu_seconds() - start
    } else {
        0.0
    };
    (result, seconds)
}

/// CSV 的一行：超出帧预算时记下错误，其余列留空。`more_fill` 是细化后填充多于统一偏移的帧数，只在每帧请求入口的
/// 细化行给出。
fn row(
    prefix: &str,
    result: &Result<(Vec<Vec<u8>>, M3Record), Error>,
    more_fill: Option<usize>,
    seek: Option<&Path>,
) -> String {
    let (frames, record) = match result {
        Ok(done) => done,
        Err(error @ Error::ConstantRateBudgetExceeded { .. }) => {
            return format!("{prefix},,,,,,,,,,,,,,,,\"{error}\"");
        }
        Err(error) => panic!("{prefix}: {error}"),
    };
    assert_eq!(record.parameter_window_start, PARAMETER_WINDOW_OFFSET);
    assert!(record.wet_bits.iter().all(|&bits| bits == 0), "{prefix}");
    assert!(
        record.smoothed_bands.iter().all(|&bands| bands == 0),
        "{prefix}"
    );
    assert!(
        record.reduced_objects.iter().all(|&count| count == 0),
        "{prefix}"
    );
    let core = seek.map(|seek| core_bits(seek, frames, &record.iframes));
    let n = frames.len() as f64;
    let total: usize = frames.iter().map(Vec::len).sum();
    let steps = &record.constant_rate;
    let offsets: f64 = steps.iter().map(|f| f64::from(f.scale_factor_offset)).sum();
    let raised = steps.iter().filter(|f| f.scale_factor_offset > 0).count();
    let refined = steps
        .iter()
        .filter(|f| f.refined_channels.contains(&true))
        .count();
    let mut by_channel = [0_usize; 5];
    for step in steps {
        for (count, &refined) in by_channel.iter_mut().zip(&step.refined_channels) {
            *count += usize::from(refined);
        }
    }
    let channel_steps: usize = by_channel.iter().sum();
    let fill: usize = steps.iter().map(|f| f.fill_bytes).sum();
    let dry: usize = record.dry_bits.iter().sum();
    format!(
        "{prefix},{},{},{},{:.2},{raised},{refined},{channel_steps},{},{},{},{:.1},{:.1},{:.1},{:.1},{},",
        record.md_compat,
        frames.len(),
        record.iframes.len(),
        offsets / n,
        by_channel.map(|count| count.to_string()).join("/"),
        more_fill.map_or(String::new(), |count| count.to_string()),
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

/// 编码一组设置的两种分配，返回两行 CSV 和各自的 CPU 时间。
fn measure(
    job: Job,
    scenes: &[(&str, Vec<ObjectMetadata>, Vec<Vec<f32>>)],
    lfe_input: &[f32],
    seek: Option<&Path>,
    timing: bool,
) -> ([String; 2], [f64; 2]) {
    let (_, objects, inputs) = scenes
        .iter()
        .find(|(name, _, _)| *name == job.scene)
        .unwrap();
    let mut pieces: Vec<&[f32]> = inputs.iter().map(Vec::as_slice).collect();
    if job.lfe {
        pieces.push(lfe_input);
    }
    let (uniform, uniform_seconds) = encode(
        config(job, CoreAllocation::Uniform),
        objects,
        &pieces,
        timing,
    );
    let (refined, refined_seconds) = encode(
        config(job, CoreAllocation::RefineWithFill),
        objects,
        &pieces,
        timing,
    );
    let prefix = format!(
        "{},{},{},{},{},{},{}",
        job.scene,
        objects.len(),
        if job.aspx { "aspx" } else { "simple" },
        job.lfe,
        job.kbps,
        job.dependency.0,
        job.bands
    );
    let independent = job.dependency.0 == "none";
    let mut more_fill = None;
    match (&uniform, &refined) {
        (Ok((uniform_frames, uniform_record)), Ok((frames, record))) => {
            assert_eq!(frames.len(), uniform_frames.len(), "{prefix}");
            let pairs = record
                .constant_rate
                .iter()
                .zip(&uniform_record.constant_rate);
            let mut count = 0;
            for (k, (step, uniform_step)) in pairs.enumerate() {
                assert!(!uniform_step.refined_channels.contains(&true), "{prefix}");
                let refined = step.refined_channels.contains(&true);
                if refined {
                    assert!(step.scale_factor_offset > 0, "{prefix} 第 {k} 帧");
                }
                // 每帧请求入口时各帧互不依赖，统一偏移的搜索与统一偏移分配相同。细化后的帧可能比统一偏移短，
                // 填充不一定减少。
                if independent {
                    let context = format!("{prefix} 第 {k} 帧");
                    assert_eq!(
                        step.scale_factor_offset, uniform_step.scale_factor_offset,
                        "{context}"
                    );
                    if uniform_step.scale_factor_offset == 0 || uniform_step.fill_bytes == 0 {
                        assert!(!refined, "{context}");
                    }
                    if !refined {
                        assert_eq!(frames[k], uniform_frames[k], "{context}");
                        assert_eq!(step, uniform_step, "{context}");
                    }
                    count += usize::from(step.fill_bytes > uniform_step.fill_bytes);
                }
            }
            if independent {
                more_fill = Some(count);
            }
        }
        (Err(uniform), Err(refined)) => assert_eq!(uniform, refined, "{prefix}"),
        _ => panic!("{prefix}: 两种分配只有一种可编"),
    }
    (
        [
            row(&format!("{prefix},uniform"), &uniform, None, seek),
            row(&format!("{prefix},refine"), &refined, more_fill, seek),
        ],
        [uniform_seconds, refined_seconds],
    )
}

fn main() {
    let mut args = std::env::args_os().skip(1);
    let inputs_dir = args.next().expect("INPUTS");
    let mut timing_path = None;
    let mut seek = None;
    while let Some(arg) = args.next() {
        if arg == "--timing" {
            if !cfg!(target_os = "linux") {
                eprintln!("--timing 需要 Linux 的 /proc/thread-self/stat；省略该选项可运行字节统计");
                std::process::exit(2);
            }
            timing_path = Some(PathBuf::from(args.next().expect("耗时文件")));
        } else {
            assert!(seek.replace(PathBuf::from(arg)).is_none());
        }
    }
    let inputs_dir = Path::new(&inputs_dir);
    let noise5 = probe_scene(inputs_dir, "noise5.txt");
    let noise15 = probe_scene(inputs_dir, "noise15.txt");
    assert_eq!((noise5.0.len(), noise15.0.len()), (5, 15));
    let (extra, extra_inputs) = extra_objects(inputs_dir);
    let mut noise20 = noise15.clone();
    noise20.0.extend(extra);
    noise20.1.extend(extra_inputs);
    let scenes = [
        ("noise5", noise5.0, noise5.1),
        ("noise15", noise15.0, noise15.1),
        ("noise20", noise20.0, noise20.1),
    ];
    let lfe_input = read_f32(&inputs_dir.join("lfe-60.wav"));
    assert!(
        scenes
            .iter()
            .flat_map(|(_, _, inputs)| inputs)
            .all(|input| input.len() == PINK_SAMPLES)
    );
    assert_eq!(lfe_input.len(), PINK_SAMPLES);
    let mut jobs = Vec::new();
    for scene in ["noise5", "noise15", "noise20"] {
        for aspx in [false, true] {
            for lfe in [false, true] {
                for kbps in [128, 256, 768, 1500] {
                    for dependency in [("none", 1, false, false), ("n24+td+reuse", 24, true, true)]
                    {
                        for bands in [23, 7] {
                            jobs.push(Job {
                                scene,
                                aspx,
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
    }
    // 各组设置相互独立，并行编码后按上面的顺序输出，结果与线程数无关。
    let next = AtomicUsize::new(0);
    let rows: Vec<OnceLock<([String; 2], [f64; 2])>> =
        jobs.iter().map(|_| OnceLock::new()).collect();
    let workers = std::thread::available_parallelism().map_or(1, NonZeroUsize::get);
    let seek = seek.as_deref();
    let timing = timing_path.is_some();
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                loop {
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    let Some(&job) = jobs.get(index) else {
                        break;
                    };
                    rows[index]
                        .set(measure(job, &scenes, &lfe_input, seek, timing))
                        .unwrap();
                }
            });
        }
    });
    let header = "scene,objects,core,lfe,rate_kbps,dependency,bands";
    println!(
        "{header},allocation,md_compat,frames,iframes,mean_offset,raised_frames,refined_frames,\
         refined_steps,refined_l_r_c_ls_rs,more_fill_frames,core_bytes,dry_bytes,fill_bytes,payload_bytes,\
         total_bytes,gain_deviations,error"
    );
    let mut times = Vec::new();
    for (job, row) in jobs.iter().zip(rows) {
        let (lines, seconds) = row.into_inner().unwrap();
        for line in lines {
            println!("{line}");
        }
        times.push(format!(
            "{},{},{},{},{},{},{},{:.2},{:.2}",
            job.scene,
            if job.aspx { "aspx" } else { "simple" },
            job.lfe,
            job.kbps,
            job.dependency.0,
            job.bands,
            workers,
            seconds[0],
            seconds[1]
        ));
    }
    if let Some(path) = timing_path {
        let mut text = String::from(
            "scene,core,lfe,rate_kbps,dependency,bands,workers,uniform_cpu_seconds,refine_cpu_seconds\n",
        );
        for line in times {
            text.push_str(&line);
            text.push('\n');
        }
        std::fs::write(path, text).expect("写入耗时");
    }
}
