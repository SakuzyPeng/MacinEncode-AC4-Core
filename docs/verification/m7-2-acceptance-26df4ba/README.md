# M7-2 跨帧编码验收

验收对象为合并提交 `26df4babcaa82560d85f1990f716471ac6d95714` 的动态五点核心编码器。Rust 1.98.0 在 macOS arm64 和 Linux x86_64 目标上构建 release 例程，Linux ELF 在 Debian 12 amd64 容器中实际执行。比较机使用 DRP 4.3.0.19350、ffprobe 及 ICLForge `5b4d9cd`。两端例程和独立驱动的 SHA-256 随逐流结果登记。[结果、入口及工具哈希](results.json)

| 正式写法 | 配置数 | 帧数 | 实解冷启入口 |
| --- | ---: | ---: | ---: |
| 固定量化 | 104 | 2,692 | 381 |
| CBR | 168 | 8,096 | 1,000 |
| 合计 | 272 | 10,788 | 1,381 |

两平台共核对 544 对 AC41、MP4 文件，全部逐字节相同。每个 MP4 样本均与 CRC 正确的 AC41 载荷逐字节相同。`stss`、ffprobe 的同步样本与 ICLForge 独立读取的全局、音频子流标志一致。CBR 另逐帧核对整数预算、帧尾填充和 DSI 码率及精度。其中 266 个 AC41 哈希互异。实读 217,420 行时间差分、513 个对象帧缺席、108 个依赖帧中的对象恢复。[输入与选项矩阵](matrix.py)

## 同一量化核心的绝对参数对照

- 从 ICLForge 的字段位置取出被测帧从 `b_some_signals_inactive` 到 `b_dmx_timing` 之前的全部位，包含该帧实际选择的 ASF 谱、LFE 及 A-SPX 数据。用规范附件的 F0、DF、DT 码本还原 dry 索引，稀疏零行恢复为 50，缺席对象恢复发送的首帧核对频率差分。另在临时源码中记录每帧最终选中候选的全部索引。记录版的两份封装均与正式例程输出相同，源端索引与独立读回逐条核对 SHA-256。[侧信息读端](side.py) · [源端索引核对](selected.py)
- 按同一场景、带数和入口间隔，另编码一条全部对象存在、稠密频率差分、逐块显式 OAMD 的流。通常使用原码率。遇到下述 4 条 128 kbps 的显式写法超预算时，先在两平台核对拒绝结果，再从 256 kbps 的模板取两份 OAMD。逐块核对位置、增益、定时和斜坡。被测流省块处，显式流须只在帧首以零时长重发已走完斜坡的相同属性。把显式 OAMD 和绝对 dry 参数写回第一步保留的核心，重算载荷长度、对齐和 TOC。这个对照用固定量化的码率信令容纳额外的侧信息，MP4 使用与节目相同的编辑窗口。对照再次用独立驱动解析，每帧复核核心位串、全部 dry 索引和两份 OAMD。固定量化下，对照还须逐字节等于单独编码的显式帧。[绝对对照与实解](verify.py) · [MP4 组轨](pack.rs)
- 每个实际入口都从空状态重新还原 dry 和两份 OAMD，核对至下一入口前或轨末。ICLForge 在核心、上混模式下各保留一台连续解码器，为被测流和同核心绝对对照同时新建冷启解码器。对实际解码器的连续与冷启元数据，从入口首个有效更新起比较，后续帧从帧首比较。两台同时冷启的解码器从入口整帧开始逐位比较每个对象的全部 float32 PCM，检查位置、增益、其他属性、更新采样及斜坡。对照额外出现的更新只允许在上一斜坡结束后以零时长重发相同属性。[冷启驱动](../m7-1-b07e7f2/cold.cpp)
- DRP 核心和显式对象模式均直接播放 AC41 与编辑后的 MP4，完整 PCM16 与相同封装的绝对对照逐采样相同。ICLForge 连续解码的逐对象 PCM 和 5.1 混音也逐位相同。固定量化双对象在 SIMPLE 和带 LFE 的 A-SPX 中，稀疏、缺席、时间差分、OAMD 复用的 16 种开关组合分别核对同一输入。

## 时序、受控码流与负例

- 位置和增益探针的第 6 帧以左前、−6 dB 结束。第 7 帧的更新依次是帧内采样 0 的左前 −6 dB、128 的右前 −12 dB、384 的左前 −6 dB。首块的两组属性都复用，其后两块都重发两组属性。ICLForge 分别在输出采样 15,777 和 16,033 交付两次跳变。跨帧增益探针在采样 5,361 和 5,409 交付时长为 599 和 551 的斜坡，起播入口请求顺延到第 3 帧。
- 将回跳延后 32 个采样，驱动在第 7 帧检出轨迹差异。在仍有 551 采样斜坡的第 2 帧多发一次零时长同目标更新，也被检出。15 对象、128 kbps 的 SIMPLE 粉噪中，有 91/98 帧的核心会随侧信息重新分配而改变；故意用单独进行 CBR 分配的流作参照，驱动在第 2 帧、对象 0、帧内采样 716 检出 PCM 差异。
- 测试外 Huffman 原型的五组依赖帧位串与 Rust 写帧器登记的 SHA-256 相同。分别放入有声的 SIMPLE、A-SPX 核心，在前置帧建立已知索引或对象缺席状态。十条受控流的目标帧逐行还原到给定值，覆盖 23、7、5、1 带、DT 与 DF、稀疏临界值及恢复存在。DRP 两种模式、两种封装的完整 PCM 及 ICLForge 连续输出均与已知绝对值对照相同，另有 60 个入口核对核心、上混冷启 PCM。这些流的 `ajoc()` 来自已逐位核对的原型，外层载荷由验收脚本组装。[受控流构造](controls.py) · [逐流结果](controls.json)
- 第 8 帧假入口保留独立标志，但把一个 dry 行改成引用上一帧。98 帧连续解码与原件的对象 PCM 完全相同。原件从该入口能解完余下 90 帧，假入口的实解在首帧报告缺少时间差分前值。[假入口实测](controls.json)

## 码率、音质与历史回归

完整 event15 在 128 kbps、N = 24、稠密 23 带时，SIMPLE、A-SPX 各有无 LFE 的四组均可通过时间差分与 OAMD 复用写出，并满足每帧 682 或 683 字节的预算。用相同入口日程关闭这两项，四组均在第 2 帧被拒绝。无 LFE 的 SIMPLE、A-SPX 至少需 847、867 字节，带 LFE 时需 865、884 字节，该帧预算为 683。四条正例的绝对对照均逐帧核对了原始 128 kbps 核心，冷启与完整播放的 PCM 对照均通过。

按 ADR-0011 的 DRP 核心窗口 `[3392, 3392 + N)` 对比未量化五路下混，按 ADR-0010 的 ICLForge 对象窗口 `[3361, 3361 + N)` 对比各自输入。160 个 CBR 音质用例记录 1,548 组全带对象 SNR 与各 31 个 1/3 倍频程的能量误差，LFE 单列于对象 PCM 检查。五锚点和截取的五路粉噪，固定量化 12、7 带与各自的 23 带对照逐样本相同。12 组同频双对象的弱路稳态 PCM 与同配置单独编码的弱对象逐位相同。[逐对象、声道和频带测量](quality.json) · [测量程序](audio_quality.py)

N = 24、时间差分和 OAMD 复用开启、上限 160、稠密且全部对象存在时，以同一配置的显式 23 带为参照。128 kbps 无 LFE 下，SIMPLE 和 A-SPX 的 12、7 带均在 noise15、共享环绕双对象和 event5 三组上同时满足平均及最低 SNR 条件。这是所测 24 个核心、LFE、码率及候选带数组合中的 4 个。以 SIMPLE 的 noise15 为例，23、12、7 带的平均 / 最低 SNR 依次为 1.782 / 1.333、2.011 / 1.474、2.042 / 1.486 dB。验收版本中，自动选带在该跨帧配置下实际写 23 带；逐帧入口且关闭跨帧选项的已登记档位写 7 带。

noise15、noise5 的 40 条 CBR 字节记录及 10 条固定量化超限记录复现前次复测的全部数值。短片和长片的 DRP 起播 PCM 哈希亦逐项复现。M3–M6 的既有 A-JOC 回归通过，M7-1 的 269 条显式参数流和 81 条自动选带流分别复现 538、162 个封装哈希，以及 3、5 条登记的拒绝路径。[字节记录](../m7-2-fixes-558bc3d/bytes.csv) · [起播记录](../m7-2-fixes-558bc3d/startup.json) · [历史回归](baseline.json)

Rust 1.98.0 的格式检查通过。缺省、仅 ASF 码表、仅 A-JOC 码表和两者同时开启的 Clippy 均通过，测试数分别为 146、237、194 和 380。

## 复跑

在仓库根目录运行。使用 M7-1 的 `INPUTS`、M6 的 `M6_WORK` 和 M3 的 `STATIC_INPUTS`。比较机需要 DRP、ffprobe、NumPy、SoundFile、先前登记的 `SEEK_DRIVER`、`FORGE_PROBE` 与该探针的 `FORGE_BUILD` 链接目录。`LINUX_ENCODER` 在共享输入和工作目录上转发命令到 Linux；`LINUX_BINARY` 是它实际执行的 x86_64 ELF。两个平台分别构建并运行同一提交的正式例程。使用当前验收目录及支持 `--settled-resends` 的冷启驱动。[输入和独立工具准备](../m7-1-b07e7f2/README.md#复跑)

```sh
V=docs/verification/m7-2-acceptance-26df4ba
TARGET="$(cargo metadata --locked --no-deps --format-version 1 | python3 -c 'import json,sys; print(json.load(sys.stdin)["target_directory"])')"
export MACINENCODE_SPEC_TABLES="$TARGET/spec-tables"
python3 tools/gen_spec_tables.py --tables all --out "$MACINENCODE_SPEC_TABLES"
cargo build --locked --release --all-features --lib --example m3_encode
ENC="$TARGET/release/examples/m3_encode"
mkdir -p artifacts
WORK="$(mktemp -d "$PWD/artifacts/m7-2-acceptance.XXXXXX")"
python3 docs/verification/m7-1-b07e7f2/build_cold.py "$FORGE_BUILD" "$WORK/cold"
for source in "$V/pack.rs" docs/verification/m6-acceptance-863bd0f/record.rs docs/verification/m7-2-bytes-9651b5e/measure.rs; do
    rustc --edition 2024 -O "$source" --extern macinencode_ac4_core="$TARGET/release/libmacinencode_ac4_core.rlib" \
      -L dependency="$TARGET/release/deps" -o "$WORK/$(basename "$source" .rs)"
done
python3 "$V/verify.py" prepare "$WORK" "$INPUTS"
python3 "$V/verify.py" encode "$WORK" "$INPUTS" --platform mac --encoder "$ENC"
python3 "$V/verify.py" encode "$WORK" "$INPUTS" --platform linux --encoder "$LINUX_ENCODER"
python3 "$V/verify.py" verify "$WORK" "$INPUTS" --encoder "$ENC" --seek "$SEEK_DRIVER" \
    --forge "$FORGE_PROBE" --cold "$WORK/cold" --pack "$WORK/pack"
python3 "$V/selected.py" "$WORK" "$INPUTS"
python3 "$V/audio_quality.py" "$WORK" "$INPUTS" "$FORGE_PROBE"
python3 "$V/controls.py" "$WORK" "$INPUTS" "$ENC" "$LINUX_ENCODER" "$SEEK_DRIVER" "$FORGE_PROBE" "$WORK/cold" "$WORK/pack"
python3 "$V/baseline.py" "$WORK" "$INPUTS" "$ENC" "$WORK/record" "$M6_WORK" "$STATIC_INPUTS" "$FORGE_PROBE"
"$WORK/measure" "$M6_WORK/noise" "$SEEK_DRIVER" > "$WORK/bytes.csv"
python3 tools/check_m7_startup.py "$ENC" > "$WORK/startup.json"
python3 "$V/report.py" "$WORK" "$ENC" "$LINUX_BINARY" "$SEEK_DRIVER" "$FORGE_PROBE" "$WORK/cold"
```

最后一步要求全部配置、选定候选的索引、音质用例和负例齐全，并将四份 JSON 写入 `WORK/report`。实解用的临时绝对对照逐条回收，独立平台的源流保留在 `WORK/mac` 和 `WORK/linux`。
