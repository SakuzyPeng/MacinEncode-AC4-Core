# M7-2 起播、稀疏矩阵与核心字节复测

编码器为 `558bc3d`，Rust 1.98.0 release，使用规范清单生成的全部码表。macOS arm64 和 Linux x86_64 分别运行编码例程。Linux 使用 GNU 目标、Debian 12 的 glibc 2.36 和 amd64 容器。独立读回使用 DRP 4.3.0.19350 和 ICLForge `5b4d9cd` 的 M6 seek 与 forge-probe 驱动。

## 播放与随机访问

- 48 kHz 中置 750 Hz 音调分别取 16,384 和 98,304 个采样。固定量化使用缺省、仅 N = 24、N = 24 加时间差分和 OAMD 复用三种写法。DRP 核心和显式对象模式直接播放 AC41、MP4，两个样片在每种播放方式下的完整 PCM 都与缺省输出逐采样一致，节目窗口均有声。[输出 PCM16 哈希](startup.json)
- 八条流覆盖 SIMPLE、A-SPX、独立 LFE、128 kbps CBR、单带稀疏矩阵和同一对象的两次位置与增益跳变。每条流 26 帧，N = 24 时入口为帧 0、1、24。两平台的 16 份封装逐字节相同。独立检查 AC41 CRC、208 个 MP4 样本、全部 24 个入口的全局与音频标志，并从每个入口冷启读到下一入口或轨末。[逐流哈希与入口](checks.json)
- 六条固定量化流用相同带数、逐帧请求入口的稠密写法作对照。DRP 两种模式、两种封装的完整 PCM 均逐采样相同。ICLForge 的逐对象 PCM 和 5.1 混音在连续解码及 18 个相同入口的冷启对照中逐位相同。单带五锚点在相同入口日程与时间差分下，开启稀疏后 raw 总长由 9,059 降至 9,012 字节。
- 两条 CBR 流逐帧符合预算，6 个入口均能解出之后的对象 PCM。固定量化和 CBR 的 Rust 读回测试另分别翻转 `b_audio_ndot` 的两个方向。把写入器中五对象、无 LFE 的该标志强置为 1 时，入口日程测试在读取 TOC 时检出与 `b_iframe_global` 的矛盾。

## 字节与回归

noise15 和 noise5 在固定量化及四档 CBR 下各跑五种选项，每个正例 98 帧。40 个正例逐帧通过 ICLForge 读回，10 个固定量化负例保留子流超限错误。核心从 `b_some_signals_inactive` 起计，到 `b_dmx_timing` 之前结束。N = 24 的静态场景有 6 个实际入口，帧号为 0、1、24、48、72、96。[50 组结果](bytes.csv)

| noise15 码率 | 缺省核心字节/帧 | 三项合用核心字节/帧 | 缺省平均偏移 | 三项合用平均偏移 |
| ---: | ---: | ---: | ---: | ---: |
| 128 kbps | 124.7 | 195.4 | 30.56 | 29.17 |
| 256 kbps | 698.7 | 783.0 | 24.80 | 24.34 |
| 768 kbps | 3303.4 | 3385.8 | 13.68 | 13.35 |
| 1500 kbps | 6995.0 | 7085.9 | 0.96 | 0.70 |

macOS 另用此前登记的配置重编 269 条 M7-1 显式参数流和 81 条自动选带流。两种封装的 700 个 SHA-256 全部与登记值相同。M6 的独立记录驱动重新编译，对 SIMPLE、128 kbps 的 event5 输出与旧驱动逐字节相同。[显式参数基线](../m7-1-b07e7f2/structure.json) · [自动选带基线](../m7-auto-760baa8/results.json)

## 复跑

先按 M7-1 验收说明准备 `INPUTS`、`SEEK_DRIVER` 和 `FORGE_PROBE`。比较机需要 DRP、ffprobe、NumPy 和 SoundFile。`LINUX_ENCODER` 为能在 Linux x86_64 上执行同一提交例程的包装器，两台编码器须能读写相同路径。单平台回放可省略 `--second-encoder`。[输入和解码工具](../m7-1-b07e7f2/README.md#复跑)

```sh
M7_TARGET="$(cargo metadata --locked --no-deps --format-version 1 | python3 -c 'import json,sys; print(json.load(sys.stdin)["target_directory"])')"
export MACINENCODE_SPEC_TABLES="$M7_TARGET/spec-tables"
python3 tools/gen_spec_tables.py --tables all --out "$MACINENCODE_SPEC_TABLES"
cargo build --locked --release --all-features --example m3_encode
M7_ENCODER="$M7_TARGET/release/examples/m3_encode"
mkdir -p artifacts
M7_WORK="$(mktemp -d "$PWD/artifacts/m7-2-check.XXXXXX")"
python3 tools/check_m7_startup.py "$M7_ENCODER" > "$M7_WORK/startup.json"
python3 docs/verification/m7-2-fixes-558bc3d/check.py "$M7_ENCODER" "$INPUTS" "$SEEK_DRIVER" "$FORGE_PROBE" "$M7_WORK" --second-encoder "$LINUX_ENCODER" > "$M7_WORK/checks.json"
```

字节统计按历史记录中的复跑步骤执行，将 `M7_REV` 设为 `558bc3d`。逐项比较生成的 `results.csv` 和本目录的 `bytes.csv`。[计量器和复跑命令](../m7-2-bytes-9651b5e/README.md#复跑)
