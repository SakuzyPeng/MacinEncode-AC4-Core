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

## 分段和编辑点

输入为 576,037 个采样，750 Hz 对象在节目采样 47,137 从左前跳到右前，独立 LFE 为 46.875 Hz。SIMPLE 和 A-SPX 分别取 N = 1、24，均启用 dry 时间差分及 OAMD 复用。四条流各有 283 帧。第 24 帧首需要前序 OAMD，两种日程均到第 25 帧才能建立绝对状态。N = 1 有 282 个入口，N = 24 有 13 个。源 MP4 的 `stss`、ffprobe 同步标志、独立读出的音频与全局入口标志逐帧一致。[复跑程序](timing.py)

在该 MP4 的 48,000 Hz 时间基下，原节目采样 `t` 位于媒体采样 `3392 + t`，实际入口帧 `k` 位于 `k × 2048`。帧号从 0 起算。`M3Record::iframe_bounds(t)` 给出前后两侧的实际入口；片首起播仍保留首帧。查找以每一个绝对时间目标为准，多个目标可能指向同一入口，末个入口之后也可能仍有节目采样。MPD 时间与样本时间轴的关系见 [DASH-IF 第 9.1 节](https://dashif.org/Guidelines-TimingModel/#timing-sampletimeline)。

GPAC 26.02 的 `MP4Box -dash 1000 -rap -frag-rap -profile onDemand` 为每条源流生成 12 个 `sidx` 引用。按 MPD 的字节范围读取每个引用，48 组 `tfdt`、`trun` 与源 sync sample 一致，`mdat` 等于对应帧载荷，ICLForge 分别冷启均能解完。N = 24 的第一个内部边界位于节目采样 47,808，第 11 个位于 537,280。N = 1 的第 11 个边界在 524,992。四个索引均覆盖 576,192 个采样，较源节目多 155 个帧尾采样。结果记录分别给出 GPAC 的实际边界、按整秒目标寻找前后入口的结果和源编辑时长。[分段和剪辑结果](timing.json)

剪辑分别从节目采样 45,761、94,912、192,017 取 4,096 点，用原帧重新组轨，只改编辑起点与时长。DRP 核心模式直接播放第一个窗口时给出 4,097 点，四种配置的显式对象模式在三个窗口均与整轨解码后裁剪有差异。ICLForge 用自身实测延迟 3,361 对齐目标窗口，从最近的实际入口依次向前试解，要求 LFE 和全带对象都与连续输出逐位相同。例如在 N = 24 的第 48 帧边界，SIMPLE 可从第 25 帧复现，A-SPX 须从流首复现。每个尝试的起点、窗口相对偏移和两路比较结果均已登记。

复跑使用 M5 的带 LFE 重封装程序，用同一库构建后可改变原节目窗口。

```sh
rustc --edition 2024 -O docs/verification/m5-routing-52e031c/remux.rs \
    --extern "macinencode_ac4_core=$TARGET/release/libmacinencode_ac4_core.rlib" \
    -L "dependency=$TARGET/release/deps" -o "$WORK/remux"
python3 "$V/timing.py" "$WORK/timing" "$ENC" "$SEEK_DRIVER" "$FORGE_PROBE" "$WORK/remux"
```
