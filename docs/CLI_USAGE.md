# CLI 用法指南

本项目的编码入口是 `crates/macinencode-ac4-core/examples/` 下的一组例程。本文是它们的完整参数参考，基础介绍见 [README](../README.md)。

| 例程 | 用途 | 需要的 feature |
| --- | --- | --- |
| [`ajoc_encode`](#ajoc_encode) | 把 1–20 个对象编成 A-JOC 码流 | `spec-tables`、`ajoc-tables` |
| [`object_encode`](#object_encode) | 把 1–2 个对象编成直接编码对象码流 | `spec-tables` |
| [`five_one_encode`](#five_one_encode) | 把六声道 WAV 编成声道式 5.1 码流 | `spec-tables` |
| [`mono_encode`](#mono_encode) | 把单声道 WAV 编成单声道码流 | `spec-tables` |
| [`mono_signals`](#验收辅助例程)、[`mono_compare`](#验收辅助例程)、[`mono_silent`](#验收辅助例程) | 生成测试信号、比较解码结果、写静音样本 | 无 |

## 准备

**使用构建包。** 从 [Build](https://github.com/SakuzyPeng/MacinEncode-AC4-Core/actions/workflows/build.yml) 的运行页下载对应平台的产物，解开外层 ZIP，再解开其中的 `.tar.gz` 或 `.zip`。四个编码程序已编入所需码表。如果当前目录中有程序和场景文件，可以直接运行下面的命令。输出目录须事先创建。

```sh
mkdir out
./ajoc_encode --core-channels 7 --cbr 256 scene.txt out
```

在 Windows PowerShell 中将 `./ajoc_encode` 写成 `.\ajoc_encode.exe`。也可把程序所在目录加入 `PATH`，使用下文省略路径的命令。三个验收辅助例程需从源码构建。

**从源码构建。**

先按[开发指南](DEVELOPMENT.md#规范码表)生成码表，再构建全部例程：

```bash
export MACINENCODE_SPEC_TABLES="$(cd "${CARGO_TARGET_DIR:-target}/spec-tables" && pwd)"
cargo build --locked --release --all-features --examples
```

可执行文件位于 `${CARGO_TARGET_DIR:-target}/release/examples/`。下文省略这一路径，可以先加入 `PATH`：

```bash
export PATH="$(cd "${CARGO_TARGET_DIR:-target}/release/examples" && pwd):$PATH"
```

也可以用 `cargo run` 直接运行，参数写在 `--` 之后：

```bash
cargo run --locked --release --all-features --example ajoc_encode -- --dynamic-core scene.txt out
```

## 通用约定

- **输入。** WAV 须为 48 kHz，采样为 16、24、32 位整数或 32 位浮点，支持 PCM 和 IEEE float 的标准扩展子格式。单声道扩展 WAV 的声道位置须为中置或未指定。
- **输出。** 编码例程在已有目录 `OUT_DIR` 下写出与输入同名的 `.ac4`（同步帧）和 `.mp4`。已存在的文件不会被覆盖，任何一步失败都不会留下部分文件。
- **退出状态。** 成功时在标准输出打印一行摘要并返回 0。失败时在标准错误打印原因并返回 1。警告和选路报告也写到标准错误。
- **`SCALE_FACTOR`。** 位置参数，缺省 160，取 0–255，数值越小量化越细。除 `mono_encode` 的固定模式外，它是块自适应比例因子的上限。验收只覆盖 160 和 136。
- **子流上限。** 对象和 5.1 码流每帧的音频与元数据子流合计最多 8192 字节，这是参考播放器的实测上限。超出时报告帧号、实际字节数和上限。

摘要给出帧数、输入采样数 `N`、延迟 `D = 3392` 和首个分析窗的起点。MP4 的编辑列表已呈现 `[D, D + N)`。同步帧没有编辑信息，在 Dolby Reference Player（DRP）上，输入采样 `t` 对应未裁剪输出的 `t + 3392`。其他解码器的延迟可能不同，见[验收方法](VERIFICATION.md#时间对齐)。

## 场景文件

`object_encode` 和 `ajoc_encode` 共用一种文本格式，每行一条指令，`#` 之后为注释：

```text
ramps r+1                        # 增益渐变的步数约定，写在首个对象之前
lfe sub.wav                      # 可选的独立 LFE，仅 ajoc_encode 的动态核心接受

object vocal.wav                 # 正前方，从采样 24000 起渐弱
position 0 1 0
event 24000 1024 gain -6

object guitar.wav                # 从左前跳到右前
position -1 1 0
gain -3
event 18944 0 position 1 1 0

object rain.wav                  # 顶层
position 0 0 1
```

| 指令 | 说明 |
| --- | --- |
| `ramps reject\|r\|r+1` | 增益渐变的写法，缺省 `reject`，只接受跳变 |
| `lfe PATH` | 一路独立 LFE，全场景至多一行 |
| `object PATH` | 开始一个对象，后续属性和事件都属于它 |
| `position X Y Z` | 位置初值，各轴取 `[-1, 1]`，X 向右、Y 向前、Z 向上，可写分数 `a/b` |
| `gain DB` | 增益初值，单位 dB，`-inf` 为静音，缺省 0 |
| `event SAMPLE DURATION position X Y Z` | 从采样 `SAMPLE` 起移动，位置只接受 `DURATION` 为 0 的跳变 |
| `event SAMPLE DURATION gain DB` | 从采样 `SAMPLE` 起用 `DURATION` 个采样改变增益 |

- 路径相对场景文件所在目录，不能含空白字符。各 WAV 须为单声道，采样数相同。
- `ramps r` 按 ICLForge 实测的约定写渐变，`ramps r+1` 按 TS 103 448 伪代码 19 写。`ajoc_encode` 不接受 `ramps r`。
- 编码前检查全部元数据。码流无法表达时报告对象序号、事件采样和原因，不会自动改动时刻或取值。限制依据见 [ADR-0002](decisions/0002-input-timeline-and-capability-profile.md) 和 [ADR-0004 第 9 条](decisions/0004-direct-object-subset.md#决策)。
- LFE 须预先低通到约 328 Hz 以内，否则报告首个超限帧。

## `ajoc_encode`

把 1–20 个对象编成 A-JOC 码流。

```text
ajoc_encode [选项...] SCENE.txt OUT_DIR [SCALE_FACTOR]
```

选项须写在场景文件之前，每项至多出现一次。

### 核心与分配

| 选项 | 缺省 | 说明 |
| --- | --- | --- |
| 无核心选项 | 静态 5.0 | [ADR-0008](decisions/0008-restricted-ajoc-subset.md) 的静态核心，1–15 个对象，保留作回归基线 |
| `--dynamic-core` | 关 | 五路动态核心，SIMPLE |
| `--aspx` | 关 | 动态核心改用最小 A-SPX，核心只编码交叉子带以下的谱线，高频由包络重建。单独使用即为动态核心，不与 `--dynamic-core` 同写 |
| `--core-channels 5\|7\|9\|11` | 5 | 指定动态核心的全带路数 |
| `--core-channels balanced\|quality` | — | 为整片自动选择路数，见[整片选路](#整片选路) |
| `--adaptive-downmix` | 自动选路时开 | 方向接近的同带对象可借用同层的空闲列，见 [ADR-0021](decisions/0021-constrained-adaptive-routing.md) |
| `--fixed-downmix` | 手动路数时开 | 保持固定声像 |

`--dynamic-core`、`--aspx`、`--core-channels` 和 `--auto-tune` 中任何一项都会启用动态核心。**下文的选项除 `--estimate-quality` 外都只适用于动态核心**，用在静态核心上会报错。

### 码率

| 选项 | 缺省 | 说明 |
| --- | --- | --- |
| `--cbr KBPS` | 固定量化 | 恒定码率，1–1500 kbps。放不下时报告帧号、所需字节数和预算 |
| `--refine-with-fill` | 关 | 用帧内剩余字节逐路细化核心量化，须与 `--cbr` 同用（[ADR-0019](decisions/0019-constant-rate-fill-refinement.md)） |

### A-JOC 参数

| 选项 | 缺省 | 说明 |
| --- | --- | --- |
| `--bands N` | 23 | 参数带数，取 23、15、12、9、7、5、3 或 1 |
| `--bands auto` | — | 仅用于 `--cbr`。命中[已验收的档位](decisions/0012-ajoc-parameter-side-rate.md#cbr-自动选带)时取 7 带，其余取 23 带。档位只覆盖五路核心 |
| `--sparse` | 关 | 省略矩阵中的零行 |
| `--absent` | 关 | 把本帧与上一帧 dry 行都为零的对象写作缺席 |
| `--coarse` | 细量化 | dry 与 wet 改用粗量化（[ADR-0013](decisions/0013-ajoc-coarse-dry-quantization.md)） |
| `--two-points` | 1 个 | 每帧写两个数据点（[ADR-0014](decisions/0014-ajoc-two-dry-data-points.md)） |
| `--decorrelators N` | 0 | 写 1–3 路去相关器和 wet 矩阵（[ADR-0015](decisions/0015-ajoc-decorrelators-and-wet-matrix.md)） |
| `--reduce-bands` | 关 | 逐对象无损约简带数，不能与 `--decorrelators` 同用（[ADR-0016](decisions/0016-ajoc-per-object-band-reduction.md)） |
| `--smoothing N` | 0 | dry 估计的时间平滑强度，1–15（[ADR-0017](decisions/0017-ajoc-dry-moment-smoothing.md)） |

这些选项各有代价。带数更少、粗量化和平滑可以省下参数位，也可能降低对象 SNR 或增加串扰。

### 入口与跨帧编码

| 选项 | 缺省 | 说明 |
| --- | --- | --- |
| `--iframe-interval N` | 1 | 在第 0、1 帧和帧号为 N 的倍数的帧请求随机访问入口。上混 OAMD 需要前值时顺延 |
| `--time-diff` | 关 | 依赖帧的参数对上一帧做时间差分 |
| `--oamd-reuse` | 关 | 两份 OAMD 复用上一有效块的属性 |

后两项只在依赖帧上起作用，通常与大于 1 的入口间隔同用。MP4 的同步样本表列出实际入口。定位起播时，要得到与连续解码一致的 PCM，还须给解码器留音频预卷。

### 等级与播放目标

| 选项 | 缺省 | 说明 |
| --- | --- | --- |
| `--md-compat N` | 最低适用等级 | 指定 1、2、3 或 7，不得低于缺省值。4 是规范的保留值，仅供实验 |
| `--playback TARGET` | 不检查 | 只允许在该目标上实测有声的配置，没有合格配置时不写文件 |

缺省等级由核心路数和对象数共同决定（[ADR-0020](decisions/0020-multichannel-ajoc-core.md)）：

| 核心路数 | 1–15 个对象 | 16–17 个 | 18–20 个 |
| ---: | ---: | ---: | ---: |
| 5 | 1 | 3 | 7 |
| 7 | 2 | 3 | 7 |
| 9 | 3 | 3 | 7 |
| 11 | 7 | 7 | 7 |

| `TARGET` | 检查范围 | 等级 1–3 | 等级 4 | 等级 7 |
| --- | --- | --- | --- | --- |
| `drp-default` | DRP 4.3.0.19350 常规模式，5.1 输出 | 有声 | 静音 | 静音 |
| `drp-core` | 同上，显式核心模式 | 有声 | 有声 | 静音 |
| `drp-objects` | 同上，显式对象模式 | 有声 | 有声 | 静音 |
| `iclforge-core` | ICLForge `5b4d9cd` 的核心对象 PCM | 有声 | 有声 | 有声 |
| `iclforge-objects` | ICLForge `5b4d9cd` 的完整对象 PCM | 有声 | 有声 | 有声 |

“有声”只表示受测标记能被识别，不评价音质。工具在运行时查静态记录，不会调用本机播放器。`drp-objects` 另要求采样数为 32 的倍数，并对短片有[起播长度要求](decisions/0024-ajoc-playback-targets.md#drp-显式对象模式的短片与时长)。

### 整片选路

`--core-channels balanced` 和 `quality` 都为整片选定一种路数，两者都以手动五路方案为参照。

- **`balanced`** 按预分析的排序逐项试编，采用首个能放入预算、且最低与平均预测 SNR 都不低于参照的布局。
- **`quality`** 试编所有合格路数。先保证最差对象不低于参照，再取平均预测 SNR 最高的一项。耗时更长。

| 选项 | 缺省 | 说明 |
| --- | --- | --- |
| `--auto-tune` | 关 | 在每种布局内比较至多九种参数组合。单独使用时取五路动态核心 |
| `--keep LIST` | 无 | 锁定逗号分隔的参数，须与 `--auto-tune` 同用。可取 `bands`、`sparse`、`absent`、`coarse`、`two-points`、`decorrelators`、`reduce-bands`、`smoothing`、`refine-with-fill` |
| `--report-candidates` | 关 | 输出每个候选的重放选项、预测评分或拒绝原因，须与自动选路或调参同用 |
| `--estimate-quality` | 关 | 输出每个对象的预测 SNR，不改变码流，静态核心也可用 |

- 显式给出的非默认参数自动保留。要锁定一个**默认值**，用 `--keep` 指明，例如 `--keep coarse` 表示保持细量化。显式的 `--bands` 总是锁定。
- 调参不会改变码率、SIMPLE 或 A-SPX、比例因子上限、入口日程、对象数、LFE 和显式等级。
- 预测 SNR 来自内置回放模型，不计 LFE，静音对象显示为 `silent`。口径见 [ADR-0022](decisions/0022-ajoc-candidate-scoring.md)，选择规则见 [ADR-0023](decisions/0023-program-selection.md)。

### 示例

以下命令使用同一个场景，各写到独立目录：

```bash
mkdir -p out/manual out/balanced out/quality
```

手动七路，锁定细量化和零路去相关，其余参数自动比较：

```bash
ajoc_encode --core-channels 7 --adaptive-downmix --cbr 256 --bands 23 \
  --auto-tune --keep coarse,decorrelators scene.txt out/manual
```

均衡选路，保持原始参数：

```bash
ajoc_encode --core-channels balanced --cbr 768 scene.txt out/balanced
```

最高质量，等级固定为 3，只考虑 DRP 常规模式可用的布局，并列出全部候选：

```bash
ajoc_encode --core-channels quality --cbr 256 --md-compat 3 --playback drp-default \
  --auto-tune --report-candidates --estimate-quality scene.txt out/quality
```

自动选路和调参会在标准错误输出一行选中的方案：

```text
selected trial 2 of 5 (zero-based), scale factor 160 | --core-channels 7 --cbr 256 --bands 23 --adaptive-downmix ...
```

用竖线之后的选项替换原编码选项，保留场景和比例因子上限，可以逐字节重现同一结果。

### 警告

以下情况仍会写出文件，同时在标准错误提示：

- 等级为 7 或 4，已知在部分 DRP 模式下静音。
- 未指定播放目标，而片长或入口位置不满足 DRP 显式对象模式的要求。
- 固定增益的对象独占一个核心声道，量化后的预测电平偏差超过 ±0.10 dB。

## `object_encode`

把 1–2 个对象编成直接编码对象码流（[ADR-0004](decisions/0004-direct-object-subset.md)）。

```bash
object_encode two-objects.txt out
```

```text
object_encode SCENE.txt OUT_DIR [SCALE_FACTOR]
```

场景格式[同上](#场景文件)，不接受 `lfe`，三种 `ramps` 写法都可用。

## `five_one_encode`

把 48 kHz 六声道 WAV 编成声道式 5.1 码流（[ADR-0005](decisions/0005-5x-channel-element-subset.md)）。

```bash
five_one_encode six.wav out
```

```text
five_one_encode INPUT.wav OUT_DIR [SCALE_FACTOR]
```

- 声道依次为 L、R、C、LFE、Ls、Rs。扩展 WAV 的声道掩码可为 0x3F、0x60F 或 0（未指定）。
- LFE 须预先低通到前 7 个比例因子带（约 328 Hz）以内，否则报告首个超限帧和功率值，不写文件。
- LFE 在 DRP 上的脉冲峰位可能比全带声道早几个采样，见 [DRP 的 LFE 相位响应](decisions/0005-5x-channel-element-subset.md#drp-的-lfe-相位响应)。

## `mono_encode`

把 48 kHz 单声道 WAV 编成单声道码流（[ADR-0003](decisions/0003-minimal-encoding-subset.md)）。

```bash
mono_encode input.wav out --adaptive
```

```text
mono_encode INPUT.wav OUT_DIR [--adaptive|--refine] [SCALE_FACTOR]
```

| 模式 | 比例因子 |
| --- | --- |
| 缺省 | 所有块固定使用 `SCALE_FACTOR` |
| `--adaptive` | 按每个长块的谱峰值选择，以 `SCALE_FACTOR` 为上限 |
| `--refine` | 在 `--adaptive` 的基础上回放重建信号，对误差超限的相邻长块试用更细的比例因子 |

注意这里的模式选项写在 `OUT_DIR` 之后。

## 验收辅助例程

这三个例程不需要规范码表。

| 命令 | 用途 |
| --- | --- |
| `mono_signals OUT_DIR` | 写出 ADR-0003 的 11 个标准测试信号，各平台逐字节相同 |
| `mono_compare [--band-limit HZ] [--pcm16-metrics] INPUT.wav DECODED.wav OFFSET CHANNEL [GAIN]` | 按已知延迟比较解码输出与编码输入，报告逐帧 SNR 和 1/3 倍频程能量误差 |
| `mono_silent OUT_DIR [FRAMES] [DELAY]` | 写出全零谱样本，只用于检查结构 |

`mono_compare` 的 `OFFSET` 由解码器决定：DRP 解 MP4 取 0，解未裁剪同步帧取 3392。Librempeg 解未裁剪同步帧取 2625。`CHANNEL` 从 0 起算。指标定义见 [ADR-0003 的单声道音频验收方法](decisions/0003-minimal-encoding-subset.md)。
