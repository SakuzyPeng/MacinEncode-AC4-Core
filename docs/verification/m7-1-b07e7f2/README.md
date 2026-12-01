# M7-1 显式编码验收

编码器为合并提交 `b07e7f2b71e872d3efa5448e4879305874461f5f`，Rust 1.98.0。269 条正例包括 98 条固定量化和 171 条 CBR。每条流在 macOS arm64 和 Linux x86_64 各编码一次，逐字节比较 AC41 和 MP4。Linux 使用 OrbStack 执行 Debian 12.15 amd64。两平台的 release 例程 SHA-256 分别为 `415b0bfc7f0fc9a4efaf151a276a36de3ceecd4b181f6be3d03d90057da38525` 和 `bd25f7cbc0fa54dabab8661620425649cbf36084f0a9f12ad05d6bb56b44b35e`。

## 结果与参照

- 11,194 个 MP4 样本与 AC41 中的 raw 帧一致。独立检查 CRC、两个子流的边界、CBR 帧长、帧尾填充及 DSI。MP4 与 TOC 一致地标出 11,114 个入口。对每个入口，ICLForge 从新解码器运行到下一入口或轨末，核心和上混两种模式均核对逐对象 PCM、OAMD 属性、更新采样与斜坡。冷启负对照在第 8 帧被拒绝。[逐流哈希、参数位数、入口及负例](structure.json)
- 从 ICLForge 的核心 OAMD 结束位开始，按规范附件的 F0、DF 码本还原全部 dry 索引。检查每个存在位、带数和稀疏掩码，独立计量的 dry 总位数按字节向上取整后与 CLI 摘要一致。24 组原探针的 AC41、MP4 哈希及核心、dry、填充平均字节数均与登记值一致。[原探针](../m7-parameter-bands-d77e186/results.json)
- 语法驱动沿用 M6 的 `seek.cpp`，其连续和冷启解析器逐字段比较。PCM 驱动保留一台连续解码器，每个入口重建被测流及显式稠密对照的解码器。对照保留该帧实际编码的核心、两份 OAMD、数据点和系数，把省略的行展开为零，把缺席对象展开成存在的全零矩阵，再计算子流长度。需要扩展的对照用固定量化的 TOC 容纳额外字节。两台同时冷启的解码器比较整帧全部 PCM 位和元数据。与连续解码比较时，入口逻辑采样 0 的更新在解码延迟后到达，从该更新生效处起核对全部属性和采样，后续依赖帧从帧首核对。[独立读回](access.py) · [实解驱动](cold.cpp)
- DRP 4.3.0.19350 以核心及显式对象两种模式解完同步帧和 MP4。ICLForge 修订为 `5b4d9cd23663458b4d3b84d1666383eca310c957`。固定量化同输入的写法对照逐采样相同。五锚点和前 48,000 采样的五路粉噪对照 23、12、7 带，覆盖 SIMPLE、A-SPX 和独立 LFE。完整五路粉噪在 A-SPX 下另验 98 帧。双对象探针经过静音、恢复发声和一段全场静音，其中单带的稀疏开关始终得到稠密写法。[逐项解码与音质](quality.json)
- 路由分离回归取 M5 的 `panned-45-pair`。逐带、逐核心配置比较 ICLForge 解出的弱对象与该对象单编固定量化的稳态 PCM，48 组均逐采样相同，窗口为解码输出的 `[16384,32768)`。自动档候选的音质门限按 ADR-0012 指定的三个比较场景分别判定，即 noise15、共享环绕双对象和位置事件。128 kbps 使用 event5，256、768 kbps 使用 event15。每个场景分别比较未舍入的逐对象平均与最低 SNR。[场景定义](cases.py) · [门限计算](quality.py)
- DRP 核心 SNR 的参照为输入对象按五路声像增益及位置事件逐采样求和，比较窗口从同步流输出采样 3392 开始。ICLForge 对象 SNR 从采样 3361 起对各自输入测量。1/3 倍频程按 2048 点周期 Hann 窗累计节目能量，末个不足帧的节目窗口补零。记录输出与参照的能量比（dB），空频带记为 `null`。独立 LFE 在对象列表中单列，音质门限覆盖全带对象。
- 历史回归覆盖 22 个静态输入、M4-1 的六对输出和 M4-2 的五组 A-SPX 探针、M5 的 38 条正例和 8 条负例、M6 的 42 条完整 CBR 流、截片首帧以及固定量化粉噪对照。M6 驱动重现 604 字节边界流，603 字节预算在首帧按预期被拒绝。另将上一正式帧的静音状态临时替换为偏移 0 试写候选的状态，新增共享弱对象测试在第二帧检出存在位由 0 变为 1。[回归结果](regression.json)

## 复跑

从仓库根目录运行。沿用已有 Cargo 构建目录。以下 `M7_WORK` 为新的实验目录，`M6_WORK` 下需要 M6 的 `noise`、`scenes`、`bounds`。可直接复用，或用 M6 的 `replay.py prepare SIGNALS_DIR M6_WORK` 从 `m1_signals` 输出生成。输入清单含 WAV 和场景文件的 SHA-256。[M6 输入及工具构建说明](../m6-acceptance-863bd0f/README.md) · [输入清单](input-hashes.json)

```sh
M7_DIR=docs/verification/m7-1-b07e7f2
M7_WORK="$PWD/artifacts/m7-1-replay"
M6_WORK="$PWD/artifacts/m6-acceptance-run"
mkdir -p "$M7_WORK"
python3 tools/gen_spec_tables.py --tables all
export MACINENCODE_SPEC_TABLES="$(cd "${CARGO_TARGET_DIR:-target}/spec-tables" && pwd)"
cargo build --locked --release --all-features --lib --example m3_encode
M7_TARGET="$(cargo metadata --locked --no-deps --format-version 1 | python3 -c 'import json,sys; print(json.load(sys.stdin)["target_directory"])')"
python3 "$M7_DIR/cases.py" prepare "$M6_WORK" "$M7_WORK/inputs"
python3 "$M7_DIR/cases.py" encode "$M7_TARGET/release/examples/m3_encode" "$M7_WORK/inputs" "$M7_WORK/mac"
```

在 Linux x86_64 上从同一提交构建正式例程，用同一份 inputs 运行 `cases.py encode`，将输出放入 `M7_WORK/linux`。本次使用已安装的 x86_64 GNU Rust target 交叉链接，在离线 amd64 Debian 容器中实际执行 Linux 例程。两平台分别生成输出，比较前核对所有正、负例。

在有 DRP、ffprobe、NumPy、SoundFile 的比较机运行下列命令。`FORGE_BUILD` 为 M6 登记的 forge-probe 构建目录，`SEEK_DRIVER` 为同一版 ICLForge 的 M6 seek 驱动。静态场景可复用 ADR-0008 的输入，或由 `tools/check_m3_levels.py --encoder ENCODER --keep M3_INPUTS` 生成。

```sh
M7_ENCODER="$M7_TARGET/release/examples/m3_encode"
python3 "$M7_DIR/build_cold.py" "$FORGE_BUILD" "$M7_WORK/cold"
python3 "$M7_DIR/access.py" "$M7_WORK" "$SEEK_DRIVER" "$M7_WORK/cold" "$FORGE_BUILD/forge-probe"
python3 "$M7_DIR/quality.py" "$M7_WORK" "$FORGE_BUILD/forge-probe"
rustc --edition 2024 -O docs/verification/m6-acceptance-863bd0f/record.rs \
    --extern macinencode_ac4_core="$M7_TARGET/release/libmacinencode_ac4_core.rlib" \
    -L dependency="$M7_TARGET/release/deps" -o "$M7_WORK/record"
python3 "$M7_DIR/regression.py" "$M7_WORK" "$M7_ENCODER" "$M7_WORK/record" "$M6_WORK" "$M3_INPUTS" "$FORGE_BUILD/forge-probe"
```

本次 seek、forge-probe 和 cold 的 SHA-256 依次为 `a9b581ab4f7cba31ed9f493122b025e542094cac24388fae69a9d8fa46ad9ea6`、`499186a80d0b589b9321ea25a320c99ad9f70d07d9aa83b0b5f0524cd5dbe4fd` 和 `ce2d4ca15ad4b94aa0ad3d129a9903c9e6b536c432c88d97c99bc11dc67d5c52`。
