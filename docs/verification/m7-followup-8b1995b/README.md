# ADR-0012 补充验证

## CBR 自动选带

显式带数的基线为 `8b1995b`。比较使用 M7-1 的完整输入、DRP 4.3.0.19350 和 ICLForge `5b4d9cd`。SIMPLE、A-SPX 各测有无 LFE。逐帧请求入口时，测 192、1500 kbps 的上限 160 稠密写法，128 kbps 的上限 136 稠密写法，以及 128 kbps、上限 160 的稀疏、缺席、两者合用。每组比较 23、12、7 带。核心 SNR 的 DRP 窗口从 3392 起，各对象的 ICLForge 窗口从 3361 起，均覆盖整个节目。记录保留各声道和对象的 SNR、逐对象 31 个频带的能量误差、封装哈希和逐流位数统计。[比较程序](bands.py) · [全部测量](bands.json)

每个候选须在 noise15、共享环绕双对象和位置事件中逐组通过 ADR-0012 第 7 条门限。128 kbps 使用 event5，较高码率使用 event15。允许缺席时增加实际触发缺席的 transition，门限相同。48 个候选中，5 个通过，对应 3 组配置；同时通过的 7、12 带取 7 带。其余两项新增登记来自既有 N = 24、启用时间差分和 OAMD 复用的 128 kbps 比较。两种核心的 7 带在完整 event15 上也通过。[跨帧音质原始记录](../m7-2-acceptance-26df4ba/quality.json)

在七个已登记档位中，本次复核新增的五个。17 条自动流的 AC41 和 MP4 在 macOS arm64 与 Linux x86_64 上均与显式基线逐字节相同。对 802 帧还原 dry、核心和上混两份 OAMD，从 474 个入口用 ICLForge 在核心和上混模式独立解码至下一入口或轨末。DRP 以两种模式解两种封装，与保留同一量化核心的绝对参数对照逐采样比较。[自动档复核](auto_check.py) · [逐流哈希及冷启结果](automatic.json)

复跑时使用 Rust 1.98 的 release 全特性 `m3_encode`。下列命令从仓库根目录运行，路径参数与 [M7-2 工具准备](../m7-2-acceptance-26df4ba/README.md#复跑)相同。`INPUTS` 是 M7-1 的输入目录，`WORK` 位于忽略的实验目录。第一条可在两个版本上用固定带数复现，第二条使用登记五个新档位后的两平台例程。

```sh
V=docs/verification/m7-followup-8b1995b
python3 "$V/bands.py" "$WORK/explicit" "$INPUTS" "$ENC" "$SEEK_DRIVER" "$FORGE_PROBE"
python3 "$V/auto_check.py" "$WORK/automatic" "$WORK/explicit/bands.json" "$INPUTS" \
    "$ENC" "$LINUX_ENCODER" "$SEEK_DRIVER" "$FORGE_PROBE" "$COLD" "$PACK"
```
