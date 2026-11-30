// ADR-0011 的一次性计量：逐帧拆分核心谱与侧信息的字节数。不属于测试套件。
//
// 复跑：把下面的函数临时粘贴到 crates/macinencode-ac4-core/src/ajoc_encoder.rs 的 `mod tests` 末尾，
// 设 PINK_WAV 为 m1_signals 写出的 pink_noise_rms_m20db.wav，然后运行
//
//     MACINENCODE_SPEC_TABLES=... PINK_WAV=... cargo test --locked --release --all-features --lib \
//         core_side_split -- --nocapture
//
// 每帧的核心谱、dry 与 OAMD 取自测试辅助函数 `expected_parts`（与编码器逐帧相同，见同模块的测试）。
// 核心谱字节：每路谱单独写成 M1 单声道帧，减去零谱 M1 帧的长度后求和。
// 侧信息字节：五路换成零谱后写出动态核心的 A-JOC 帧，含 TOC、两份 OAMD、dry 参数和 presentation 子流。
// 依赖帧不能单独以首帧序号写出，计量时跳过并报告。

#[test]
fn core_side_split() {
    use crate::frame::{SequenceCounter, write_ajoc_frame, write_raw_frame};

    let path = std::env::var("PINK_WAV").expect("PINK_WAV");
    let bytes = std::fs::read(path).expect("读取粉噪");
    let pos = bytes.windows(4).position(|w| w == b"data").expect("data 块");
    let len = u32::from_le_bytes(bytes[pos + 4..pos + 8].try_into().unwrap()) as usize;
    let pink: Vec<f32> = bytes[pos + 8..pos + 8 + len]
        .chunks_exact(4)
        .map(|c| f32::from_le_bytes(c.try_into().unwrap()))
        .collect();
    // 与 probe.py 的 POSITIONS 和 SHIFT 相同，取前 48000 个采样。
    let grid: [(f64, f64); 15] = [
        (-1.0, 1.0), (1.0, 1.0), (0.0, 1.0), (-1.0, 0.0), (1.0, 0.0),
        (-1.0, -1.0), (1.0, -1.0), (-15.0 / 31.0, 1.0), (15.0 / 31.0, 1.0), (-1.0, 15.0 / 31.0),
        (1.0, 15.0 / 31.0), (0.0, -1.0), (-15.0 / 31.0, 0.0), (15.0 / 31.0, 0.0), (0.0, 0.0),
    ];
    let noise = |count: usize| -> (Vec<ObjectMetadata>, Vec<Vec<f32>>) {
        (0..count)
            .map(|k| {
                let start = k * 13_107;
                let shifted = pink[start..].iter().chain(&pink[..start]).copied().take(48_000);
                let (x, y) = grid[k];
                (fixed(RoomPosition { x, y, z: 0.0 }, 0.0), shifted.collect())
            })
            .unzip()
    };
    let (anchor_objects, anchor_inputs) = anchors();
    let mut event_objects: Vec<_> = anchor_objects.iter().cycle().take(15).cloned().collect();
    let jump = |sample, x| Event { sample, duration: 0, target: RoomPosition { x, ..LEFT_FRONT } };
    event_objects[0].position.events = vec![jump(2081, 1.0), jump(8193, -1.0)];
    let event_inputs: Vec<_> = anchor_inputs.iter().cycle().take(15).cloned().collect();
    let (noise5_objects, noise5_inputs) = noise(5);
    let (noise15_objects, noise15_inputs) = noise(15);
    let zero = [0; AJOC_CORE_CHANNELS].map(|_| LongFrameSpectrum::zero(160));
    let empty = write_raw_frame(SequenceCounter::FIRST, &LongFrameSpectrum::zero(160), 16_384)
        .unwrap()
        .len();
    for (name, objects, inputs) in [
        ("anchors", anchor_objects, anchor_inputs),
        ("event15", event_objects, event_inputs),
        ("noise5", noise5_objects, noise5_inputs),
        ("noise15", noise15_objects, noise15_inputs),
    ] {
        let parts = expected_parts(&objects, &inputs, PARAMETER_WINDOW_OFFSET);
        let (mut core_sum, mut side_sum, mut core_max, mut side_max, mut counted) = (0, 0, 0, 0, 0);
        for (k, (spectra, dry, oamd)) in parts.iter().enumerate() {
            let side = match write_ajoc_frame(
                SequenceCounter::FIRST,
                AjocDownmix::Dynamic,
                &zero,
                dry,
                oamd,
                16_384,
            ) {
                Ok(frame) => frame.len(),
                Err(error) => {
                    println!("SPLIT {name} frame {k} skipped: {error}");
                    continue;
                }
            };
            let core: usize = spectra
                .iter()
                .map(|s| write_raw_frame(SequenceCounter::FIRST, s, 16_384).unwrap().len() - empty)
                .sum();
            core_sum += core;
            side_sum += side;
            core_max = core_max.max(core);
            side_max = side_max.max(side);
            counted += 1;
        }
        let kbps = |b: usize| b as f64 * 8.0 * 48_000.0 / 2048.0 / 1000.0 / counted as f64;
        println!(
            "SPLIT {name}: {counted} of {} frames; core mean {:.1} kbps, max {core_max} B; \
             side mean {:.1} kbps, max {side_max} B",
            parts.len(),
            kbps(core_sum),
            kbps(side_sum),
        );
    }
}
