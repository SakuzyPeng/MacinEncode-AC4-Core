# M5 独立 LFE 的起播、MP4 编辑与扬声器路由

复测使用 M5 验收清单中全部 32 条带 LFE 的固定量化码流，覆盖 SIMPLE 和 A-SPX。每次读取输入时先核对 AC41 和 MP4 的 SHA-256、同步帧 CRC 及两种封装的逐帧载荷。[输入与码流清单](../m5-acceptance-66e08f5/streams.json) · [ADR-0010 验收范围](../../decisions/0010-dynamic-core-lfe.md)

## 实测结果

- **5.1 起播。** 复制同轨末尾的静音 I 帧作预卷，重排序号。ICLForge 核对了 32 条流的预卷对象样本均为零，首帧增益和位置更新与节目首帧一致。DRP 从采样 `3392 + 2048 × 预卷帧数` 起取节目。对每条同步流，一帧与两帧预卷在核心、显式对象两种模式下各自得到逐采样相同的六声道 PCM。直接起播与两帧预卷相比，核心模式 32 条均相同，显式对象模式有 28 条不同。[DRP 逐轨比较](startup.json) · [ICLForge 预卷核对](forge-layouts.json)
- **MP4 编辑。** 对 8 条流保持音频载荷相同，改变预卷帧数和编辑窗口，共比较 56 个组合。若编辑窗口只呈现节目，即使媒体中有一帧或两帧预卷，显式对象模式仍有 6 条与两帧预卷同步流的节目 PCM 不同。让一帧预卷进入呈现窗口，再从导出的 PCM 中去掉这 2048 个采样，8 条均与参照逐采样相同。[逐项差异与渲染日志摘要](edits.json)
- **LFE 路由。** 测试分别使用 300 Hz LFE 单听，以及五锚点配 60 Hz 或静音 LFE。DRP 在 3.1、Lo/Ro 配置下播放单听输入时，两种核心写法在显式对象模式的 LFE 声道峰值均为 17496 个 PCM16 单位，核心模式的四声道均为零。ICLForge 的 1.0、2.0 输出在单听时为零，5.1、7.1、7.1.4 中只有 LFE 声道有信号，且逐采样等于对象 0。DRP 报告另列出了播放器拒绝打开的配置。[DRP 布局与下混读数](drp-layouts.json) · [ICLForge 对象与扬声器读数](forge-layouts.json)

## 复跑

从仓库根目录运行。登记环境为 macOS arm64、Rust 1.98.0、Python 3.13.2、NumPy 2.3.2、SoundFile 0.14.0、ffprobe 8.0.1、DRP 4.3.0.19350 和 ICLForge `5b4d9cd`。DRP 导出 48 kHz PCM16，关闭低频扩展。[工具版本与 ICLForge 链接对象哈希](../m5-acceptance-66e08f5/summary.json) · [渲染参数](common.py)

`M5_STREAMS` 指向 M5 验收的编码输出，下面默认复用本次实验的本地目录。重建时按验收记录用 `m1_signals` 生成输入信号，再运行 `replay.py prepare` 和 `replay.py encode`。`M5_FORGE_BUILD` 指向登记的 ICLForge 标量构建目录，内含 `build.ninja`、`forge-probe` 及其链接对象。布局探针复用这些对象，只编译自己的 C++ 入口。[M5 输入准备与编码](../m5-acceptance-66e08f5/replay.py) · [独立对象驱动](../m6-acceptance-863bd0f/forge-probe.cpp)

```sh
set -e
probes=docs/verification/m5-routing-52e031c
streams=${M5_STREAMS:-artifacts/m5-routing-followup/encoder}
forge_build=${M5_FORGE_BUILD:-artifacts/m2-acceptance-0b86ebf/forge/forge-build}
mkdir -p artifacts
out=$(mktemp -d "$PWD/artifacts/m5-routing.XXXXXXXX")
target_dir=$(cargo metadata --locked --no-deps --format-version 1 | python3 -c 'import json, sys; print(json.load(sys.stdin)["target_directory"])')
cargo build --locked --release --lib
rustc --edition 2024 -O "$probes/remux.rs" \
    --extern "macinencode_ac4_core=$target_dir/release/libmacinencode_ac4_core.rlib" \
    -L "dependency=$target_dir/release/deps" -o "$out/remux"
python3 "$probes/startup.py" "$streams" "$out/startup.json"
python3 "$probes/edits.py" "$streams" "$out/remux" "$out/edits.json"
python3 "$probes/drp_layouts.py" "$streams" "$out/drp-layouts.json"
python3 "$probes/forge_layouts.py" "$streams" "$forge_build" "$out/forge-layouts.json"
for report in startup edits drp-layouts forge-layouts; do
    cmp "$probes/$report.json" "$out/$report.json"
done
```
