# ADR-0005：5.1 声道元素子集（M3 前置）

- 状态：Proposed
- 日期：2026-11-27

## 背景

[ADR-0003](0003-minimal-encoding-subset.md) 的「进入 M3 的条件」有两项：M2 验收通过；在 M1 的单声道 ASF 之上实现多声道元素，
并接入 A-JOC 码本。静态下混时，`audio_data_ajoc` 在 `b_static_dmx = 1` 时调用 `audio_data_chan(b_lfe ? 5.1 : 5.0, b_iframe)`
（`TS103190-2:v1.3.1:6.2.3.4`），经 `audio_data_chan`（`TS103190-2:v1.3.1:6.2.3.1`）进入 Part 1 的 `5_X_channel_element`
（`TS103190-1:v1.4.1:4.2.6.6`）。

A-JOC 码流的声道元素只能由支持 A-JOC 的解码器读出。ADR-0003 固定的 Librempeg 版本在对象分支直接返回错误
（[ADR-0004 直接对象同步帧实测](0004-direct-object-subset.md#直接对象同步帧实测)）。为了在接入 A-JOC 之前单独验收这个元素，
本决定先定义一个声道式 5.1 子集，不经过对象或 A-JOC 的解码路径。它不是 M3，也不改变 ADR-0003 的阶段顺序：M3 仍须等 M2 验收通过。

规范基线同 ADR-0003 的 [spec/MANIFEST.json](../../spec/MANIFEST.json)。

## 决策

1. **范围。**
   - 一个 presentation、一个声道式子流组、一个音频子流，声道模式为 5.1：`channel_mode = 0b1110`、`ch_mode = 4`
     （表 56，`TS103190-2:v1.3.1:6.3.2.7.2`）。
   - 选 5.1 而不选 5.0 是工程选择：A-JOC 静态下混在 `b_lfe = 1` 时用 5.1 核心，L3/L4 预算也含可选 LFE。
     5.0 是同一元素去掉 LFE 的情形，需要时单独补测。
   - `5_X_codec_mode = SIMPLE`（表 97，`TS103190-1:v1.4.1:4.3.5.6`），不用 A-SPX、A-CPL 和立体声处理。

2. **TOC 与 presentation。** 沿用 ADR-0003 第 2、3 条，以下不同：
   - `md_compat = 1`。表 55 的 track 数不计 `mono_data()` 中置 `b_lfe` 的 LFE，5.1 有 5 个 track，`md_compat = 0` 只允许 2 个
     （`TS103190-2:v1.3.1:6.3.2.2.3`）。
   - `ac4_substream_info_chan` 写 `channel_mode = 0b1110`，其余字段同 M1：`b_sf_multiplier = 0`、`b_bitrate_info = 0`、
     `b_audio_ndot = 1`、`substream_index = 0`（`TS103190-2:v1.3.1:6.2.1.8`）。
   - 子流 0 为音频子流，子流 1 为 presentation 子流，同 M1。每帧都是 I 帧。

3. **5.X 声道元素。** 音频子流的 `audio_data_chan(5.1)` 即 `5_X_channel_element(1, b_iframe)`，依次写出：
   - `5_X_codec_mode = 0`（3 位）。SIMPLE 不写 `aspx_config`，I 帧与否不改变元素内容。
   - LFE 的 `mono_data(1)`：`spec_frontend` 隐含为 ASF，`sf_info_lfe` 固定长帧，`max_sfb[0]` 占 `n_msfbl_bits = 3` 位，
     再写 `sf_data(ASF)`（表 21、表 35、表 106，`TS103190-1:v1.4.1:4.2.6.2`、`TS103190-1:v1.4.1:4.2.7.2`、
     `TS103190-1:v1.4.1:4.3.6.2.1`）。
   - `coding_config = 0`（2 位）和 `2ch_mode = 0`（1 位）。第一个 `two_channel_data` 载 [L, R]，第二个载 [Ls, Rs]，
     随后的 `mono_data(0)` 载 C（表 180，`TS103190-1:v1.4.1:5.3.4.3.1`）。
   - 两个 `two_channel_data` 都写 `b_enable_mdct_stereo_proc = 0`。两个声道依次写 `sf_info(ASF, 0, 0)`，再依次写 `sf_data(ASF)`，
     不写 `chparam_info`（表 26，`TS103190-1:v1.4.1:4.2.6.7`）。这四个声道的 ASF 前端由语法指定。
     中置 C 走 `mono_data(0)`，先写一位 `spec_frontend = 0`，再写 `sf_info` 和 `sf_data`（表 21，`TS103190-1:v1.4.1:4.2.6.2`）。
   - 五个全带声道都沿用 M1 的 ASF 长帧编码并关闭 SNF。实现时逐位核对同一 PCM、同一量化下各声道的 `sf_info` 和
     `sf_data`，并在非静音中置用例中核对 `b_long_frame` 前的前端选择位。
   - 立体声处理和三、四、五声道的联合编码留到码率工作。
   - `metadata()` 沿用 M1。`b_more_basic_metadata = 0`，`basic_metadata` 中 5.X 专有的下混和预混字段都不出现；
     `b_dialog = 0`，`b_channels_classifier = 0`（`TS103190-2:v1.3.1:6.2.7.2`、`TS103190-2:v1.3.1:6.2.7.4`）。

4. **LFE 的频带。** 三位 `max_sfb[0]` 至多表示 7 个比例因子带。按 2048 点变换的频带偏移（`TS103190-1:v1.4.1` 表 B.4），
   可传输的谱线索引为 0–27，上沿约 328 Hz。
   - 设输入有 N 个采样，预检使用满幅为 1 的 LFE PCM。对 M1 分帧中与输入有交集的每个 4096 采样 KBD 窗，取 `LongFrameMdct::forward`
     的未量化谱 `X`。预检遇到输入边界时按端点镜像延拓，`x[-1] = x[0]`、`x[N] = x[N−1]`，短片段按相同规则反复延拓。
     这样首尾补零造成的跳变不会计入输入带宽。
   - 令 `M = 2048`，全带功率 `P = Σ X[k]² / (2M²)` 取全部 M 条谱线，带外功率 `P_out` 用同一公式取 `28 ≤ k < M`。
     若 `P_out > max(0.01 × P, 10⁻¹⁰)`，返回含首个超限帧号及两个功率值的结构化错误，供调用方定位或显式低通。
     1% 的相对容差用于容纳分析窗泄漏，绝对底限用于近静音段。两项都是本子集的工程选择，判定与量化上限无关。
   - 输入通过后，编码用 M1 的首尾补零规则分析。选块比例因子和量化前将索引 28 及以上的谱线置零，按保留的量化值写出实际 `max_sfb[0]`。

5. **presentation 子流。** 按伪代码 25 和 26，`pres_ch_mode = 4`。`ac4_substream_info_chan` 的 `ch_mode = 4` 属于表 71 的
   「其他情形」，所以 `pres_ch_mode_core = −1`（`TS103190-2:v1.3.1:6.3.3.1.27`、`TS103190-2:v1.3.1:6.3.3.1.28`）。
   presentation 子流（`TS103190-2:v1.3.1:6.2.2.3`）因此在 M1 的字段之后多写三位：
   - `custom_dmx_data` 中 `bs_ch_config = −1`，只因 `pres_ch_mode ≥ 3` 写 `b_stereo_dmx_coeff = 0`
     （`TS103190-2:v1.3.1:6.2.9.2`）；
   - `loud_corr` 中 `b_objects = 0`，只因 `pres_ch_mode > 1` 写 `b_loro_loud_comp = 0` 和 `b_ltrt_loud_comp = 0`
     （`TS103190-2:v1.3.1:6.2.9.1`）。

6. **封装。** 同步帧和 MP4 沿用 ADR-0003 第 8 条的帧格式与时间轴。码流版本 2、presentation 版本 1、`md_compat = 1`
   对应同步帧媒体类型 `audio/ac4; version=02.01.01` 和 MP4 的 MIME codecs 参数 `ac-4.02.01.01`
   （`TS103190-1:v1.4.1:G.2`、`TS103190-2:v1.3.1:C`、`TS103190-2:v1.3.1:E.13`）。
   MP4 样本条目及 `dac4` 按以下取值（`TS103190-2:v1.3.1:E.10.1`、`TS103190-2:v1.3.1:E.11.1`）。
   - `md_compat = 1`，`b_presentation_channel_coded = 1`，`dsi_presentation_ch_mode = 4`。
   - `presentation_v1_channel_groups` 置 L/R（组 0）、C（组 1）、Ls/Rs（组 2）和 LFE（组 6）。
     伪代码 E.3 在 `2 ≤ pres_ch_mode ≤ 10` 时只置组 0、1、2，没有置 LFE 所在的组 6。该字段的写入说明要求按原始内容中实际存在的
     声道组逐个置位，表 A.27 把 LFE 列为组 6（`TS103190-2:v1.3.1:E.10.2`、`TS103190-2:v1.3.1:E.10.3`）。本子集按表 A.27 置组 6，
     列为待核对项。
   - `b_presentation_core_differs` 按 E.10.2 的字面规则在 `pres_ch_mode_core = −1` 时为 true，与 M1、M2 同一待核对项。
   - `ac4_substream_group_dsi` 写 `b_channel_coded = 1`、`n_substreams = 1`、`dsi_sf_multiplier = 0`、
     `b_substream_bitrate_indicator = 0`，`dsi_substream_channel_groups` 与 presentation 的声道组相同。
   - `channelcount` 按表 E.3 的建议写首个 presentation 的输出声道数 6（`TS103190-2:v1.3.1:E.4`）。是否改用 Dolby 的固定值 2，
     与 M1 的 `channelcount` 一并决定。

7. **输入与时间。**
   - 输入为 6 路 48 kHz PCM，按 L、R、C、LFE、Ls、Rs 排列，与 WAVE 的 5.1 声道顺序一致，属于工程选择。
   - 每个声道的分帧、MDCT 窗、帧原点和编码延迟 `D` 都与 M1 相同，各声道之间没有额外延迟。
   - 量化采用 M1 的验收配置，即块自适应，上限 160 和 136，每个声道独立选比例因子。

8. **能力描述**，对应 ADR-0002 第 3 条：

   | 项目 | 5.1 子集 | 依据 |
   | --- | --- | --- |
   | 采样率与帧长 | 48 kHz、2048 个采样、`frame_rate_index = 13` | ADR-0002 第 2 条 |
   | 声道 | L、R、C、Ls、Rs 五个全带声道加一路 LFE | 第 1 条 |
   | 全带声道 | 各自独立的 ASF 长帧编码，不做联合立体声 | 第 3 条 |
   | LFE | 按未量化带外功率预检，最多传前 7 个比例因子带 | 第 4 条 |
   | 元数据 | 无对象与 OAMD，presentation 的下混与响度校正字段均写缺省 | 第 3、5 条 |

## LFE 输入预检复核

在 `abfe22b` 的 `LongFrameMdct` 上按第 4 条检查 `m1_signals` 的 −6 dBFS 标准正弦。
100 Hz 的 49 个分析窗全部通过，最大带外功率占比为 0.101%。只取前 2049 个采样时，三个窗也全部通过，最大占比为 0.104%。
997 Hz 各窗的占比均超过 99.6%，首个超限帧为 0。将同一 997 Hz 输入的峰值缩放到 −90 和 −110 dBFS，
前者在第 0 帧被拒绝，后者通过绝对底限。数字静音的两项功率均为零。

## 后续验收

沿用 ADR-0003 第 12 条的四层验收，以下为新增或改动：

- **结构**：独立解析器读回码流版本 2、一个 presentation、`md_compat = 1`、`channel_mode = 0b1110` 和两个子流。
  `dac4` 读回 `dsi_presentation_ch_mode = 4` 及声道组，与 TOC 一致。核对两种 MIME 声明的版本和兼容级与码流一致。
  两种封装的实解帧数、解析错误和同步帧 CRC 错误均按 M1 的方法记录。
- **时间**：在六个声道的不同采样位置各放一个脉冲，独立编码。每个脉冲只在对应输出声道出现，各声道延迟相同，并与 M1 的 `D` 一致。
  LFE 使用通过第 4 条预检的带限脉冲，以送入编码器的 PCM 峰值采样为计时原点。
- **音频**：五个全带声道分别用 M1 的标准信号，门限沿用 M1 块自适应配置的 SNR 与频带口径。LFE 另用通带内的低频正弦和带限噪声验收。
  两档量化上限都须能编码上述 100 Hz 正弦，在第 0 帧拒绝 −6 dBFS 的 997 Hz 正弦，并从合格码流逐帧读回 `max_sfb[0] ≤ 7`。
- **确定性**：Linux x86_64 与 macOS arm64 的两种封装逐字节相同，以码流哈希回归。
- **独立解码器**：DRP 按 5.1 输出直接比较声道，记录是否有下混或重映射。Librempeg 能否解码 SIMPLE 模式的 5.X 元素须先实测。

## 未决问题

- 伪代码 E.3 与表 A.27 对 LFE 声道组的分歧，需用独立解码器或外部码流的 `dac4` 核对。
- `b_presentation_core_differs` 的取值，同 ADR-0003 第 8 条。
- 5.1 的 `channelcount` 取 6 还是 2，与 M1 一并决定。
