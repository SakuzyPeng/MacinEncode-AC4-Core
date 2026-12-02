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

## 对象缺席时的插值

两个对象分别在左前、右前独占一路核心，持续输入 750、2250 Hz 的音调，共 48,000 个采样。用一带细量化的绝对 F0 写入 60 或零点 50。两份 OAMD、核心谱、入口和右对象的矩阵对每次比较都相同。第 10 帧起让左对象缺席，参照流在相同的数据点传左对象的五个零行。第三条对照把恢复非零推迟一帧。三条流各自重新计算长度、同步和 CRC，并用 MP4 样本独立读回全部载荷。[码流构造与实解](absence.py)

前一帧分别保持非零、在起点 0 以长度 1 归零，或在起点 31 才开始长度 64 的归零斜坡。缺席及恢复的（起始时隙，长度，连续缺席帧数）分别取 (0, 1, 1)、(7, 4, 3)、(31, 1, 1)、(0, 32, 1)、(31, 64, 3)。每种核心的 15 条显式零参照产生 15 种不同的左对象波形。相应的缺席流与参照在 DRP 全部六声道以及 ICLForge 两个对象上全程逐采样相同。迟一帧恢复时，DRP 显式混音出现 325–2,580 个差异采样位置，ICLForge 左对象出现 639–2,623 个。[各组首末差异、峰差及 PCM 哈希](absence.json)

```sh
python3 "$V/absence.py" "$WORK/absence" "$ENC" "$SEEK_DRIVER" "$FORGE_PROBE" "$PACK"
```

## DME 在其他内容上的参数带数

用 `macinac4 trace` 重新解析 21 条已编码媒体，逐流核对原始文件的 SHA-256、完整帧数、解析失败数和带数直方图。原 13 条重现 2,235 帧、25,817 个带参数对象帧。新增六种输入共八条，19,930 个缺席对象帧单列，带数统计只计实际传送参数的 2,235 个对象帧。[完整读回与计数](dme.json)

| 等级 | 码率（kbps） | DME 模式 | 新增码流 | 有参数对象帧 | 带数 |
| --- | ---: | --- | ---: | ---: | ---: |
| L4 | 128 | general | 1 | 189 | 7 |
| L4 | 256 | general | 1 | 297 | 7 |
| L3 | 768 | general | 1 | 88 | 12 |
| L4 | 768 | general | 3 | 475 | 12 |
| L4 | 768 | 3DoF | 1 | 88 | 12 |
| L4 | 1500 | general | 1 | 1,098 | 23 |

既有输入保存在外部参考源码的 `vectors` 及 `tmp/drp_pcm_crosscheck`。单对象沿六个位置运动，另五种输入将 12,562.5–18,187.5 Hz 音调单独使用或与 1 kHz 锚点组合。复跑读取原作业、输入配方或溯源清单，逐条核对媒体哈希。输出记录含检查器指纹。[移动单对象的作业记录](https://github.com/SakuzyPeng/MacinDecode-AC4-Core/blob/5b3df51d96bc613fcbe9f5fef12af4482f4b9069/vectors/probe_axes_single_object/provenance.json) · [高频与锚点配方](https://github.com/SakuzyPeng/MacinDecode-AC4-Core/blob/a1410f01ee30e006f938472be9ebbcd341ffb4a3/docs/experiments/aspx_phase_investigation.json) · [三组多音配方](https://github.com/SakuzyPeng/MacinDecode-AC4-Core/blob/ed3b90bc67444a218650a2b49859a45b798d8228/docs/experiments/aspx_remaining_investigation.json)

```sh
python3 "$V/dme.py" "$DME_SOURCE_ROOT" "$MACINAC4_INSPECTOR" "$WORK/dme.json"
```
