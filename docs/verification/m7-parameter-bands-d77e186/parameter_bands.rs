// ADR-0012 的参数带数探针，由 probe.py measure 在 d77e186 的临时源码副本中运行。
// bands.patch 只在该副本中生效：PROBE_BANDS_CODE 同时切换 dry 估计所用的表 28 列和写出的
// ajoc_num_bands_code，正式编码器的其余部分不变。23 带时输出须与 M6 验收登记的哈希相同。

/// M6 验收登记的 SIMPLE、上限 160 输出：场景、kbps、AC41 与 MP4 的 SHA-256。
const M6_SIMPLE: [(&str, u32, &str, &str); 8] = [
    (
        "noise5",
        128,
        "13b2fc232daa5677707317463056b233eba610a60c3a05a25a8a48da0ab636a2",
        "a68ee4c8d37189ff40566ff4c03d6385842d8c00c87755c664b051d177f6cd0b",
    ),
    (
        "noise5",
        256,
        "451847d90439fe74605f02ed64a042d8712f3afdae2db26527e695803b665b42",
        "4930cf5efb301b9bf9fe90e3287bcd2ceb706baa176e674465f1953d98857fd1",
    ),
    (
        "noise5",
        768,
        "5a85fe3fbf394cc3956ecd281fc2713adfbec176d45ee08b94053d5eb53afa37",
        "da96e048151908d62d05e9ddb4fb3c1763b281620f732072df341acc2b600247",
    ),
    (
        "noise5",
        1500,
        "0f0d0bd17f5bd3038d80fe24c6bf3a273c0dbd8bec8053539a338bf598e00d52",
        "8e70dcf24804d74fdaacbceaafd110446aae518650cbaa460ea514ca6a2dce3c",
    ),
    (
        "noise15",
        128,
        "46bba559d1a643bf14081982b7052f770a43a4e77ca3b42ba803c6fdd4eb0df4",
        "bf85993be596f69a05706f611db6ac9812e7d1da783202bed30a0aaa015b3fc1",
    ),
    (
        "noise15",
        256,
        "fc464222fd0ef774a7011949fc1f9098dec75091866481c25fd056b252d803ef",
        "2c1a2739b6cd28e6c07889c13c644bcc5649284054d159d5aa30ce758a4bf51e",
    ),
    (
        "noise15",
        768,
        "314a2d9ccba42096916504ff821556384ec3dcbcf5eecd9ad31c46333c15448c",
        "c20d088f3cb95a7cc015beafb935b4007a83886ffa7ab607461af16352488c0a",
    ),
    (
        "noise15",
        1500,
        "4e76a8b6e29da6ae0ec0294ef9853b9ff346288432f14bfa5df0b4b3c0174a85",
        "6eb6e636e588019b994229c9989eb5a84b9bb03db021acce10b1f736ee677569",
    ),
];

/// 按 m3_encode 的方式编码 `--dynamic-core --cbr KBPS SCENE OUT 160`，返回 raw 帧、AC41、MP4 和编码记录。
fn probe_encode(name: &str, kbps: u32) -> (Vec<Vec<u8>>, Vec<u8>, Vec<u8>, M3Record) {
    use crate::m7_scene::{ObjectInputs, parse_scene};

    let directory = std::path::PathBuf::from(std::env::var_os("M7_INPUTS").expect("M7_INPUTS"));
    let path = directory.join(format!("{name}.txt"));
    let scene = parse_scene(&std::fs::read_to_string(&path).expect("场景文件")).expect("场景");
    let metadata = scene.metadata();
    let lfe = scene.lfe.is_some();
    let rate = RateControl::Constant(ConstantBitRate::new(kbps * 1000).expect("码率合法"));
    let config = M3Config {
        downmix: AjocDownmix::Dynamic,
        aspx: false,
        lfe,
        scale_factor: 160,
        frame_limit_bytes: 16_384,
        gain_ramps: scene.ramps,
        rate,
    };
    let mut encoder = M3Encoder::new(config, &metadata).expect("配置合法");
    let inputs = ObjectInputs::open(&path, &scene).expect("输入");
    encoder
        .check_events_within(inputs.samples())
        .expect("事件在输入内");
    let mut raw = Vec::new();
    inputs
        .stream(|slices| {
            raw.extend(encoder.push(slices).map_err(|e| e.to_string())?);
            Ok(())
        })
        .expect("逐块编码");
    let record = encoder.finish_into(&mut raw).expect("编完尾帧");
    let mut sync = Vec::new();
    for frame in &raw {
        sync.extend(crate::write_sync_frame(frame).expect("同步帧"));
    }
    let edit = crate::EditWindow {
        delay: record.delay,
        samples: record.input_samples,
    };
    let mp4 = crate::write_ajoc_mp4(&raw, edit, AjocDownmix::Dynamic, metadata.len(), lfe, rate)
        .expect("MP4");
    (raw, sync, mp4, record)
}

/// 音频载荷中的五项按位计，其余按字节计，合计覆盖整个 raw 帧。
#[derive(Debug, Default, Clone, Copy)]
struct Split {
    toc: usize,
    audio_size_field: usize,
    core: usize,
    core_oamd: usize,
    ctrl: usize,
    dry: usize,
    rest: usize,
    audio_metadata: usize,
    presentation: usize,
    fill: usize,
}

fn code_length(book: &crate::ajoc::AjocCodebook, index: usize) -> Option<usize> {
    book.codes
        .get(index)
        .map(|&(length, _)| usize::from(length))
}

/// 一行 dry 索引的频率差分码长：首带 F0，其余各带 DF 编 `(q[i] − q[i−1]) mod 101`（伪代码 16）。
fn df_bits(row: &[u8]) -> usize {
    use crate::ajoc::{AJOC_HCB_DRY_FINE_DF, AJOC_HCB_DRY_FINE_F0};
    let first = row.first().expect("至少一个参数带");
    let mut bits = code_length(&AJOC_HCB_DRY_FINE_F0, usize::from(*first)).expect("F0 码字");
    for pair in row.windows(2) {
        let delta = (usize::from(pair[1]) + 101 - usize::from(pair[0])) % 101;
        bits += code_length(&AJOC_HCB_DRY_FINE_DF, delta).expect("DF 码字");
    }
    bits
}

/// 相对上一帧同一行的时间差分码长：各带 DT 编 `q − q_prev + cb_off`，不取模。超出码本时返回 `None`。
fn dt_bits(row: &[u8], previous: &[u8]) -> Option<usize> {
    use crate::ajoc::AJOC_HCB_DRY_FINE_DT;
    row.iter()
        .zip(previous)
        .map(|(&q, &p)| {
            let index = i32::from(q) - i32::from(p) + i32::from(AJOC_HCB_DRY_FINE_DT.offset);
            usize::try_from(index)
                .ok()
                .and_then(|i| code_length(&AJOC_HCB_DRY_FINE_DT, i))
        })
        .sum()
}

/// 独立读一个 SIMPLE 动态核心 CBR 帧，返回各部分大小与按对象、核心列排列的 dry 索引。
fn split_frame(frame: &[u8], code: u8, bands: usize) -> (Split, Vec<Vec<Vec<u8>>>) {
    use crate::ajoc::{AJOC_HCB_DRY_FINE_DF, AJOC_HCB_DRY_FINE_F0};
    use crate::asf::tests::{Reader, decode_mono_data, decode_two_channel_data, read_codeword};

    let (info, payload, audio_substream_bytes) =
        crate::frame::probe_ajoc_sample_layout(frame).expect("TOC 和子流边界");
    assert!(info.independent && info.constant_rate && !info.lfe && !info.aspx);
    let objects = info.objects;
    let (toc, fill) = (payload.start, frame.len() - payload.end);
    let substreams = frame.get(payload).expect("子流在帧内");
    let (audio_substream, presentation) = substreams
        .split_at_checked(audio_substream_bytes)
        .expect("TOC 声明的音频子流长度");
    let (header, body) = audio_substream
        .split_first_chunk::<2>()
        .expect("audio_size");
    let size = u16::from_be_bytes(*header);
    assert_eq!(size & 1, 0, "audio_size 无扩展位");
    let (audio, metadata) = body
        .split_at_checked(usize::from(size >> 1))
        .expect("音频载荷");
    assert_eq!(
        (metadata.len(), presentation.len()),
        (2, 3),
        "探针的两个子流尾部"
    );
    let mut r = Reader::new(audio);

    // audio_data_ajoc() 的动态核心与核心 OAMD（TS103190-2:v1.3.1:6.2.3.4、6.2.4.4）。
    assert_eq!(r.bits(2), 0, "五路均活动，SIMPLE");
    decode_two_channel_data(&mut r);
    assert_eq!(r.bits(1), 0, "var_coding_config");
    decode_two_channel_data(&mut r);
    decode_mono_data(&mut r);
    let core = r.tell();
    assert_eq!(r.bits(1), 1, "b_dmx_timing");
    assert_eq!(r.bits(4), 1, "零起点，一个核心 OAMD 块");
    assert_eq!(r.bits(8), 0, "块偏移与斜坡时长为零");
    for _ in 0..AJOC_CORE_CHANNELS {
        assert_eq!(r.bits(2), 1, "活动对象、缺省增益");
        r.bits(17);
        assert_eq!(r.bits(2), 3, "缺省区域和其他渲染属性");
        assert_eq!(r.bits(13), 0x1080, "一字节附加表，关闭 trim");
    }
    let core_oamd = r.tell() - core;

    // ajoc_ctrl_info()、ajoc_data()（TS103190-2:v1.3.1:6.2.5.2、6.2.5.3）。
    let ctrl_start = r.tell();
    assert_eq!(r.bits(4), 0, "无 OAMD 扩展和去相关器");
    let present = u32::try_from(objects).expect("至多 15 个对象");
    assert_eq!(r.bits(present), (1 << objects) - 1, "全部对象存在");
    assert_eq!(r.bits(2), 1, "一个数据点");
    assert_eq!(r.bits(11), 0, "从时隙 0 一步切换");
    for _ in 0..objects {
        assert_eq!(
            r.bits(5),
            u64::from(code) << 2,
            "参数带数、细量化、稠密矩阵"
        );
    }
    assert_eq!(r.bits(1), 1, "b_nodt");
    let ctrl = r.tell() - ctrl_start;
    let dry_start = r.tell();
    let mut indices = Vec::new();
    for _ in 0..objects {
        let mut rows = Vec::new();
        for _ in 0..AJOC_CORE_CHANNELS {
            let mut q = read_codeword(&mut r, AJOC_HCB_DRY_FINE_F0.codes);
            let mut row = vec![u8::try_from(q).expect("索引在 0–100 内")];
            for _ in 1..bands {
                q = (q + read_codeword(&mut r, AJOC_HCB_DRY_FINE_DF.codes)) % 101;
                row.push(u8::try_from(q).expect("索引在 0–100 内"));
            }
            rows.push(row);
        }
        indices.push(rows);
    }
    let dry = r.tell() - dry_start;
    assert_eq!(r.bits(4), 8, "矩阵之后是下混 DE 配置");
    let rest = audio.len() * 8 - (dry_start + dry);
    assert_eq!(
        core + core_oamd
            + ctrl
            + dry
            + rest
            + 8 * (toc + header.len() + metadata.len() + presentation.len() + fill),
        frame.len() * 8,
        "分类合计等于 raw 帧长"
    );
    let split = Split {
        toc,
        audio_size_field: header.len(),
        core,
        core_oamd,
        ctrl,
        dry,
        rest,
        audio_metadata: metadata.len(),
        presentation: presentation.len(),
        fill,
    };
    (split, indices)
}

/// 一个对象的 dry 位数：`cost` 给出每行的码长，可选用稀疏矩阵省略全零行（每对象另写 5 个存在标志）。
fn object_bits(rows: &[Vec<u8>], cost: impl Fn(usize, &[u8]) -> usize, sparse: bool) -> usize {
    let dense: usize = rows.iter().enumerate().map(|(ch, row)| cost(ch, row)).sum();
    if !sparse {
        return dense;
    }
    let kept: usize = rows
        .iter()
        .enumerate()
        .filter(|(_, row)| row.iter().any(|&q| q != crate::ajoc::FINE_DRY_ZERO))
        .map(|(ch, row)| cost(ch, row))
        .sum();
    dense.min(AJOC_CORE_CHANNELS + kept)
}

#[test]
fn m7_probe_parameter_bands() {
    use sha2::{Digest, Sha256};

    let out = std::path::PathBuf::from(std::env::var_os("M7_OUTPUT").expect("M7_OUTPUT"));
    for name in ["noise15", "noise5"] {
        for code in [0_u8, 2, 4] {
            crate::PROBE_BANDS_CODE.set(code);
            let bands = crate::probe_bands().1;
            for kbps in [128_u32, 256, 768, 1500] {
                let (raw, sync, mp4, record) = probe_encode(name, kbps);
                let sync_sha256 = format!("{:x}", Sha256::digest(&sync));
                let mp4_sha256 = format!("{:x}", Sha256::digest(&mp4));
                if code == 0 {
                    let (_, _, ac41, iso) = M6_SIMPLE
                        .iter()
                        .find(|(scene, rate, ..)| *scene == name && *rate == kbps)
                        .expect("登记的 23 带对照");
                    assert_eq!(
                        (sync_sha256.as_str(), mp4_sha256.as_str()),
                        (*ac41, *iso),
                        "{name} {kbps}"
                    );
                }
                let stem = format!("{name}-simple-{kbps}-b{bands}");
                std::fs::write(out.join(format!("{stem}.ac4")), &sync).expect("写 AC41");
                std::fs::write(out.join(format!("{stem}.mp4")), &mp4).expect("写 MP4");

                let mut total = Split::default();
                let (mut sparse, mut with_dt, mut dt_sparse) = (0, 0, 0);
                let mut previous: Option<Vec<Vec<Vec<u8>>>> = None;
                for (k, frame) in raw.iter().enumerate() {
                    let budget = ConstantBitRate::new(kbps * 1000)
                        .and_then(|rate| rate.frame_bytes(k as u64))
                        .expect("帧预算");
                    assert_eq!(frame.len(), budget, "{stem} 第 {k} 帧");
                    let (split, indices) = split_frame(frame, code, bands);
                    let df = |_: usize, row: &[u8]| df_bits(row);
                    let frame_written: usize = indices
                        .iter()
                        .map(|rows| object_bits(rows, df, false))
                        .sum();
                    assert_eq!(frame_written, split.dry, "{stem} 第 {k} 帧的码长复算");
                    let frame_sparse: usize =
                        indices.iter().map(|rows| object_bits(rows, df, true)).sum();
                    sparse += frame_sparse;
                    if let Some(reference) = &previous {
                        // ajoc_b_nodt = 0：每行写 diff_type，取频率差分与时间差分中较短者。
                        for (rows, prior) in indices.iter().zip(reference) {
                            let best = |ch: usize, row: &[u8]| {
                                let time = dt_bits(row, &prior[ch]).unwrap_or(usize::MAX);
                                1 + df_bits(row).min(time)
                            };
                            with_dt += object_bits(rows, best, false);
                            dt_sparse += object_bits(rows, best, true);
                        }
                    } else {
                        // 只有第 0 帧是 I 帧，沿用 b_dfonly 的频率差分。
                        with_dt += frame_written;
                        dt_sparse += frame_sparse;
                    }
                    for (sum, part) in [
                        (&mut total.toc, split.toc),
                        (&mut total.audio_size_field, split.audio_size_field),
                        (&mut total.core, split.core),
                        (&mut total.core_oamd, split.core_oamd),
                        (&mut total.ctrl, split.ctrl),
                        (&mut total.dry, split.dry),
                        (&mut total.rest, split.rest),
                        (&mut total.audio_metadata, split.audio_metadata),
                        (&mut total.presentation, split.presentation),
                        (&mut total.fill, split.fill),
                    ] {
                        *sum += part;
                    }
                    previous = Some(indices);
                }
                let frames = raw.len();
                let offsets: Vec<u8> = record
                    .constant_rate
                    .iter()
                    .map(|frame| frame.scale_factor_offset)
                    .collect();
                let per_frame = |sum: usize, n: usize| sum as f64 / n as f64;
                println!(
                    "M7 {{\"scene\": \"{name}\", \"kbps\": {kbps}, \"bands\": {bands}, \"frames\": {frames}, \
                     \"offset_min\": {}, \"offset_max\": {}, \"offset_mean\": {:.3}, \"raised_frames\": {}, \
                     \"mean_bytes\": {{\"toc\": {:.3}, \"audio_size_field\": {:.3}, \"core\": {:.3}, \"core_oamd\": {:.3}, \
                     \"ajoc_ctrl\": {:.3}, \"dry\": {:.3}, \"rest_of_audio\": {:.3}, \"audio_metadata\": {:.3}, \
                     \"other_substreams\": {:.3}, \"fill\": {:.3}}}, \
                     \"dry_estimates_bytes\": {{\"sparse_zero_rows\": {:.3}, \"time_differential\": {:.3}, \
                     \"time_differential_and_sparse\": {:.3}}}, \
                     \"sync_sha256\": \"{sync_sha256}\", \"mp4_sha256\": \"{mp4_sha256}\"}}",
                    offsets.iter().min().expect("帧"),
                    offsets.iter().max().expect("帧"),
                    per_frame(offsets.iter().map(|&o| usize::from(o)).sum(), frames),
                    offsets.iter().filter(|&&o| o > 0).count(),
                    per_frame(total.toc, frames),
                    per_frame(total.audio_size_field, frames),
                    per_frame(total.core, frames) / 8.0,
                    per_frame(total.core_oamd, frames) / 8.0,
                    per_frame(total.ctrl, frames) / 8.0,
                    per_frame(total.dry, frames) / 8.0,
                    per_frame(total.rest, frames) / 8.0,
                    per_frame(total.audio_metadata, frames),
                    per_frame(total.presentation, frames),
                    per_frame(total.fill, frames),
                    per_frame(sparse, frames) / 8.0,
                    per_frame(with_dt, frames) / 8.0,
                    per_frame(dt_sparse, frames) / 8.0,
                );
            }
        }
    }
}
