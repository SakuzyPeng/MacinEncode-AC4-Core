# ADR-0011 第 6 条验收复跑

编码器提交为 `863bd0ffeb76a22f2040e1294b865155a337c4bd`。运行目录放在 `artifacts/`，Cargo 复用现有构建缓存。Python 核对程序使用 NumPy、SoundFile 和标准库。所有命令均从仓库根目录运行。

## 输入与编码

按仓库 README 生成两套码表。下例使用仓库内的 `target`。每个平台分别编译正式例程和读取公开 `M3Record` 的小程序。后者为每帧输出偏移、填充、raw 长度及原始字节，验收时逐帧与正式例程的同步帧比较。

```sh
DIR=docs/verification/m6-acceptance-863bd0f
WORK="$PWD/artifacts/m6-acceptance-run"
mkdir -p "$WORK"
export MACINENCODE_SPEC_TABLES="$PWD/target/spec-tables"
cargo build --locked --release --all-features --lib --example m3_encode --example m1_compare --example m1_signals
rustc --edition 2024 -O "$DIR/record.rs" \
    --extern macinencode_ac4_core=target/release/libmacinencode_ac4_core.rlib \
    -L dependency=target/release/deps -o "$WORK/record"
```

准备机只需生成一份输入，将 `scenes/`、`noise/` 和 `bounds/` 原样交给另一平台。`prepare` 核对 M5 的文件清单、粉噪的登记哈希和 15 路循环移位。以下命令的输出目录应为新目录。

```sh
mkdir "$WORK/signals"
target/release/examples/m1_signals "$WORK/signals"
python3 "$DIR/replay.py" prepare "$WORK/signals" "$WORK"
PLATFORM=mac                       # 另一平台取 linux
ENCODER="$PWD/target/release/examples/m3_encode"
python3 "$DIR/replay.py" encode "$ENCODER" "$WORK" "$WORK/$PLATFORM"
python3 "$DIR/replay.py" boundary "$WORK/record" "$WORK" "$PLATFORM"
python3 docs/verification/m5-acceptance-66e08f5/replay.py encode "$ENCODER" "$WORK/scenes" "$WORK/fixed-$PLATFORM"
python3 docs/verification/m6-rate-probe-1cd980e/probe.py encode "$ENCODER" "$WORK/noise" "$WORK/old-noise-$PLATFORM" > "$WORK/old-noise-$PLATFORM.json"
```

完整节目由 `m3_encode` 写同步帧和 MP4。`boundary` 直接给公开编码器 113250 或 113100 bit/s，仅向其送入 2048 个采样。604 字节的正例另封为仅含该独立首帧的 MP4，编辑窗口为 `[0, 2048)`。603 字节的负例核对首帧错误变体及全部字段。

## 独立读回与音频

将两平台的编码输出、`prefix`、`prefix-linux` 和两份负例诊断置于同一个 `WORK`。在比较机运行前一阶段的独立候选扫描，复用原探针的临时源码副本和当前构建缓存。

```sh
python3 "$DIR/replay.py" records "$WORK/record" "$WORK"
python3 docs/verification/m6-rate-probe-1cd980e/probe.py measure "$WORK/noise" "$WORK/historical-controls" > "$WORK/control-sweep.log"
python3 "$DIR/structure.py" "$WORK" "$SEEK_DRIVER"
python3 "$DIR/controls.py" "$WORK" "$SEEK_DRIVER"
python3 "$DIR/audio.py" "$WORK" "$FORGE_PROBE" "$PWD/target/release/examples/m1_compare"
```

`SEEK_DRIVER` 和 `FORGE_PROBE` 分别为本目录 `seek.cpp` 和 `forge-probe.cpp` 的可执行文件，链接 ICLForge 修订 `5b4d9cd23663458b4d3b84d1666383eca310c957` 的 AC-4 解码器。对象 PCM 驱动另链接同版本的 `Ac4ObjectRenderer`。本次复用了 M5 已登记的两个独立工具。DRP 和 ffprobe 取自 PATH。[工具、链接对象清单与哈希](../m5-acceptance-66e08f5/summary.json)

- `structure.json` 记录两种封装的 SHA-256、raw 帧长、DSI 精度、逐轨偏移直方图和填充范围。按 MP4 样本表在每个入口新建 ICLForge 解析器，与连续解析逐帧比较全部语法记录，直到下一入口或轨末。
- `decodes.json` 记录两种封装在 DRP 两种模式下的输出长度，以及 ICLForge 逐帧核对对象数后的 PCM 哈希。带 LFE 的 CBR 与同输入固定量化逐采样比较。DRP 使用两个静音 I 帧预卷，窗口从 7488 起，ICLForge 从原始对象 0 的采样 3361 起。
- `quality.json` 的五个全带声道按 L、R、C、Ls、Rs 对应 DRP 核心模式输出的零基列 0、1、2、4、5。原始同步帧从采样 3392 起取完整节目，与各自错位的 float32 粉噪直接比较，增益为 1。另核对 MP4 编辑后从采样 0 起的核心 PCM。
- 全带 SNR 按整段参考与误差能量计。18 kHz 以下的 SNR、逐帧周期 Hann 窗、IEC 十进制 1/3 倍频程和逐帧 −30 dB 入选条件沿用 ADR-0003。`third_octave_db` 按共同的 `centers_hz` 列出跨帧累计的有符号能量误差，空值表示频带无参考能量。`frame_band_error_range_db` 统计入选帧带的极值。用 `m1_compare --band-limit 18000` 逐路交叉核对全带、通带整体 SNR 及通带帧带误差极值。
- `controls.json` 核对历史源上独立试写的 256 个候选及三个固定偏移对照流。从 ICLForge 给出的核心 OAMD 结束位开始，用规范附件的 F0、DF 码本独立解出当前首帧的 1725 个 dry 索引。它还检验 M5 全部登记输出、固定量化粉噪的 8 种结果及固定 A-SPX 加 LFE 的对照。

补充的历史回归输入、档位、平台和覆盖数见 [验收汇总](summary.json)。生成的码表、媒体和专有工具保存在本机。
