# M3 静态核心复核

编码器基线为 `52e031c4a014c9c4b8c65d0a4c03e4ea8f54e6fb`。所有正式输入均走 `m3_encode` 的静态 5.0、SIMPLE、23 带细量化路径。本次在 macOS arm64 使用 DRP 4.3.0.19350、ICLForge `5b4d9cd23663458b4d3b84d1666383eca310c957`、ffprobe 8.0.1 和 MediaInfoLib 26.01。输入为合成的 48 kHz 单声道 PCM16。两种播放器各按自身延迟对齐；稳态对象标记另在未裁剪输出采样 `[16384, 32768)` 作复投影。[结论与适用范围](../../decisions/0008-restricted-ajoc-subset.md#静态核心遗留问题复核)

## 共享环绕

弱对象峰值 80，位置码 (25, 31, 0)，比后排正中的强对象超前 90°；强对象峰值 16000。两者同为 7312.5 Hz。DRP 的核心模式直接给出 Ls、Rs，取差可消去理想下混中居中的强对象。以弱对象单编的同一核心差分为参照，合编在上限 160 下的幅度高 16.10 dB，相位偏 +69.51°；136 下分别为 +0.88 dB 和 −3.93°。这些差异出现在上混之前。[核心差分和对象波形](surround.json)

交换对照只替换弱对象的五列 dry。每帧重算长度、对齐和 CRC，再读回核心、目标矩阵、DE 与 OAMD。额外两条对照在所有带给弱对象写等幅的 Ls＋Rs 或 Ls−Rs，分别取得线性组合的实解波形。以同档位单编对象的 float32 本体为目标，在完整稳态窗内枚举 10,201 组合法的 Ls、Rs 常数，用相位和幅度共同决定最小 RMS，再把选出的系数写入码流复测。上限 160 的最优索引为 (52, 48)，136 为 (92, 8)。这次枚举固定了窗口和全频带系数；逐带、逐时隙变化的矩阵有更多自由度。[交换与常数系数对照](surround.json)

## 固定增益、对象身份与声像

固定中置的目标峰值为 1200。为覆盖 −49 至 +15 dB 而避免输入削顶，本体峰值取 `min(16000, 1200 / g)`，每档按实际目标 `g × 本体峰值` 计 dB。对全部正细量化级独立求最小 dB 误差，再比较编码器所选索引、首次告警、ICLForge 读回的 OAMD 增益及 DRP 呈现电平。能达到 ±0.10 dB 的档位为 **−14、−13、−12、−9、−8、−6、−4、−3、0、+1、+2、+3、+6、+8、+14 dB**。其余 50 档在该单锚点配置下均超限。−14 dB 虽已用到上端点，实测误差仍只有 −0.020 dB；−49 dB 的呈现幅度已接近 PCM16 末位。静音对象的输入本体带信号，两台解码器的输出为数字零。[全部档位](gains.json) · [ETSI Part 2 第 5.7.3.3 条和表 30](https://www.etsi.org/deliver/etsi_ts/103100_103199/10319002/01.03.01_60/ts_10319002v010301p.pdf#page=83)

7、15 对象的中心频率和输入沿用历史登记。预期的五列标记带索引从输入位置、增益按 ADR-0008 第 6 条计算；每个对象在帧 5–15（含）读回一次完整标记带。逐对象单独编码 M2，用其本体标记作为电平基准。交换前两行保留相同位置和 OAMD，衰减负例只把末行自己标记带的中置索引从 60 改到 55。前者检出两个对象身份互换，后者在两条流中分别检出 −6.014、−6.012 dB。原始 DRP 5.1 混音与逐个 M2 的六声道输出之和比较，两组的单个标记最大电平差分别为 0.05231、0.05244 dB。五锚点另逐路、逐帧比较 M1 的 ASF 码字；全静音和完全相消对照包括排空帧。[对象身份、ASF 与静音](identity.json)

八个空间位置分别实解原流、原流核心以及保留原位置 OAMD、换用固定中置核心和 dry 的对照。每个五分量向量按自身的标记幅度二范数归一化，数组顺序为 L、R、C、Ls、Rs。DRP 核心对第 5 条声像预测的最大分量差为 0.002645，完整模式对固定核心对照为 0.000023。ICLForge 的对象本体与预测最大相差 0.030 dB，其应用层 `Ac4ObjectRenderer(k5X)` 另有声像分配，例如位置 (25, 31, 0) 在 DRP 落到 Ls、Rs，在该应用渲染器落到 L、Ls。两者均使用同一位置码。[归一化声道向量与对象电平](spatial.json)

## 时间与随机访问

位置在采样 5376 和 15680 跳变。以未经编码的两个独占核心列，直接按 QMF 伪代码 65 重算连续 640 点滤波历史、分带矩、两组正则化解及量化索引。14 帧的 1610 个值与读回完全一致。分析窗前移 6、1 隙分别错 68、46 项，后移 1、6 隙分别错 42、37 项。这一对照测量编码端分析窗。

解码端另用同一脉冲核心，对比恒定中置系数与第 12 帧开始切换的系数。在各自恒定对照的峰位，分别按输入加 3392（DRP）和加 3361（ICLForge）取比值。原点在时隙 0 时试长度 1，原点在时隙 7 时试长度 1 和 4。以相同的六时隙分析历史计算当隙和下一隙开始推进的两个模型，六组观测中 DRP 与前者均相差不到 0.000045，ICLForge 与后者均相差不到 0.000007。这一有效时差为 64 个采样。起点 7 和长度 4 使用专为复核重组的对照码流。另外，从已登记的写帧测试重新导出历史脉冲，四条同步流哈希和 DRP 峰值均与原记录一致，两组峰值比分别为 6319/12303 和 1。[当前编码核心的脉冲比值](timing.json) · [历史对照及播放器参数](../ajoc-controls-d8ec245.json)

2、15 对象的节目均长 28,929 个采样，上限 136。首个对象从采样 6142 开始渐入，按 `ramps r+1` 编码；第二个对象先改变增益，再从右前跳到中置。另 13 个对象使用独立频率标记。每条流 16 帧，第 3、4 帧依赖前帧。每个同步入口冷启，两台解码器均比较入口对应采样到节目末尾。ICLForge 在还有足够节目长度的非零入口，从偏移 2555–2655 起，对象本体逐值吻合；两条流最末两个入口分别只剩 2305 和 257 个节目采样，冷启到末尾仍有差异。DRP 最晚一个差异在入口对应节目采样后的 8372 处。按已经实解的各入口后缀回查，自第 8 帧起，提前 2 帧（ICLForge）或 3 帧（DRP）即可从目标采样逐值复现。在依赖帧附近须再回到更早的同步入口。这些读数用于这两条节目。[绝对元数据、逐入口 PCM 和预卷](seek.json)

## 复跑

在仓库根目录操作，沿用已有 Cargo target 与已生成的规范码表。Python 需要 NumPy、SoundFile、pypdf。ICLForge 的 `forge-probe` 和标量解码链接对象使用 M2 登记的构建，`trace` 只另编译一个入口文件。它从独立 TOC 解析器取子流边界、对象数和入口标志，从语法回调取 ASF、A-JOC、DE、定时与上混 OAMD 的位偏移。Python 使用规范附件的码本解出 dry 索引，重组成原始帧并比对字节。输入同步流逐帧验 CRC，ffprobe 抽出的 MP4 样本逐字节对照，入口按 MP4 样本表核对。[ICLForge 驱动来源](../m6-acceptance-863bd0f/README.md) · [DRP 选项](../../../tools/check_m3_levels.py)

```sh
DIR="$PWD/docs/verification/m3-followup-52e031c"
WORK="$PWD/artifacts/m3-followup-run"
TARGET=$(cargo metadata --locked --no-deps --format-version 1 | python3 -c 'import json,sys; print(json.load(sys.stdin)["target_directory"])')
export MACINENCODE_SPEC_TABLES="$TARGET/spec-tables"
EXAMPLES="$TARGET/release/examples"
mkdir -p "$WORK"
cargo build --locked --release --all-features --example m1_encode --example m2_encode --example m3_encode
# FORGE_BUILD 为已登记的标量构建目录，其中有 build.ninja 和 forge-probe。
FORGE="$FORGE_BUILD/forge-probe"
TRACE="$WORK/trace"
python3 "$DIR/build_trace.py" "$FORGE_BUILD" "$TRACE"
python3 tools/check_m3_levels.py --encoder "$EXAMPLES/m3_encode" --keep "$WORK/baseline" > "$WORK/baseline.json"
python3 "$DIR/surround.py" "$WORK" "$TRACE" "$FORGE"
python3 "$DIR/identity.py" "$WORK" "$EXAMPLES" "$TRACE" "$FORGE"
for probe in gains timing seek spatial; do
    python3 "$DIR/$probe.py" "$WORK" "$EXAMPLES/m3_encode" "$TRACE" "$FORGE"
done
```

跨平台复跑用 `compare_encoders.py` 作为 `m3_encode` 的可执行包装器。设置 `M3_VERIFY_MAC` 为原 macOS 编码器、`M3_VERIFY_LINUX` 为接受相同路径和参数的 Linux 编码器命令、`M3_VERIFY_LOG` 为新的 JSONL 路径。将包装器复制到运行目录命名为 `m3_encode` 并赋予执行权限，同目录链接原 `m1_encode`、`m2_encode`；令 `EXAMPLES` 指向该目录，再以新 `WORK` 复跑上面的测量命令。两平台共享输入。只有两种封装逐字节吻合、标准错误也一致才登记一次；重组的负对照在比较机生成。[两平台编码比对记录](paired.jsonl)

本次 106 次成对编码得到 102 组不同的 AC41 / MP4 输出，包含 21 组已登记的 M3 历史哈希。Rust 为 1.98.0。Linux 在 Debian bookworm amd64 容器执行，复用 `760baa8` 构建的例程；从该提交到 `52e031c` 的 crates 源码树相同，哈希为 `eb82be67be2557d400be16dee3b7c2269e4503e9`，Cargo 配置清单、锁文件和码表生成器也相同。静态帧解析和两台播放器均在比较机运行。工具 SHA-256 如下。[逐次封装哈希](paired.jsonl)

| 工具 | SHA-256 |
| --- | --- |
| macOS m3_encode | `d7b6171ed2026f62de1caa8bba98b1a45ba849082aa5e5c22a45094c1c761eca` |
| Linux m3_encode | `abadc4eb33e190904ee7d36b7930e187d24ff0e9357e55669d7208e08b26eb94` |
| ICLForge forge-probe | `499186a80d0b589b9321ea25a320c99ad9f70d07d9aa83b0b5f0524cd5dbe4fd` |
| ICLForge 静态帧 trace | `9b0125f75e76d2a5a36766589173557e8893fcd74a0f2f526478c66a95986127` |
