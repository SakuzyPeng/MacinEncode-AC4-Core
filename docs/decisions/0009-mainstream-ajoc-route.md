# ADR-0009：A-JOC 五点动态下混与最小 A-SPX

- 状态：Proposed
- 日期：2026-11-29

## 背景

M1 至 M3 使用 SIMPLE，M3 的核心是静态 5.0。M4-1 拟复用 M3 的下混音频和 dry 估计，先验证动态核心的对象分配、元数据和封装信令。M4-2 再加入 Dolby A-JOC 样本中观察到的长帧 A-SPX，单独测量时延和高频能量。[ADR-0001](0001-independent-encoder-boundary.md) · [ADR-0003](0003-minimal-encoding-subset.md)

下文的样本统计限于 MacinDecode-AC4-Core 在提交 `15f2975` 登记的 12 份 Dolby A-JOC 码流。另外，同一来源的 DME 5.1 声道式 768 kbps 样本在首帧使用 SIMPLE（`5_X_codec_mode = 0`，表 97，`TS103190-1:v1.4.1:4.3.5.6`）。[A-JOC 样本清单](https://github.com/SakuzyPeng/MacinDecode-AC4-Core/blob/15f2975af79488daf8d64a5010f6f91d20b6519d/vectors/objects_baseline.json)

DRP 是本项目的独立解码参考，ICLForge 提供全带对象 PCM。MacinDecode 可用于结构读回及已校准场景的额外交叉对照。阶段验收依据本仓库的受控输入、独立解码和数学判据。[ADR-0001 第 6 条](0001-independent-encoder-boundary.md#决策)

## 依据

### 规范

1. **TOC。** `b_static_dmx = 0` 时，TOC 写 `n_fullband_dmx_signals_minus1` 和核心一侧的 `bed_dyn_obj_assignment()`
   （`TS103190-2:v1.3.1:6.2.1.9`、`TS103190-2:v1.3.1:6.2.1.10`）。
2. **`audio_data_ajoc`。** 核心改用 `var_channel_element()`，其后依次是核心的 `b_dmx_timing`、`oamd_timing_data()`、
   `oamd_dyndata_single()` 和 `b_oamd_extension_present`。再往后是与 M3 相同的 `ajoc()`、`ajoc_dmx_de_data()` 和完整模式的 OAMD
   （`TS103190-2:v1.3.1:6.2.3.4`）。解码器用第一份 OAMD 做核心解码，用第二份做完整解码（`TS103190-2:v1.3.1:4.8.3.4.2`）。
   两次 `oamd_dyndata_single()` 共用音频子流的 `b_iframe = b_audio_ndot`。每个对象的首块由 `b_no_delta = b_iframe && block_index == 0` 控制。动态对象写位置，LFE 等非动态对象走另一分支（`TS103190-2:v1.3.1:6.2.2.2`、`TS103190-2:v1.3.1:6.2.8.3`）。
3. **`var_channel_element()`。**（`TS103190-2:v1.3.1:6.2.4.4`）
   - 先写 `var_codec_mode`。取 A-SPX 时，I 帧写 `aspx_config()`；信号数不超过 5 时，再写 `companding_control()`。
   - 5 路且无 LFE 时，依次写 `two_channel_data()`、`var_coding_config`、`two_channel_data()` 和 `mono_data(0)`；
     `var_coding_config` 取 1 时，后两项换成 `three_channel_data()`。
   - 取 A-SPX 时，最后再写两个 `aspx_data_2ch()` 和一个 `aspx_data_1ch()`。
   - 伪代码 14a 把末尾三路排到 A-JOC 输入的最前面（`TS103190-2:v1.3.1:5.7.2.1`）：
     编码顺序 `[a, b]`、`[c, d]`、`e` 对应 `Qin_AJOC = [c, d, e, a, b]`。
4. **dac4。** 动态核心按对象描述。表 71 和伪代码 26 给出 `pres_ch_mode_core = −1`（`TS103190-2:v1.3.1:6.3.3.1.28`）。
   表 E.11 的编码栏要求 `ac4_presentation_v1_dsi` 写 `b_presentation_core_differs = 1`、`b_presentation_core_channel_coded = 0`，随后直接写 `b_presentation_filter`（`TS103190-2:v1.3.1:E.10.1`、`TS103190-2:v1.3.1:E.10.2`）。
   子流 DSI 写 `b_static_dmx = 0` 和 `n_dmx_objects_minus1`（`TS103190-2:v1.3.1:E.11`）。
5. **OAMD 的位置。** A-JOC 的 OAMD 公共数据和定时数据既可以放在 OAMD 子流，也可以分别放在 `ac4_substream_info_ajoc` 和
   `audio_data_ajoc`（表 7，`TS103190-2:v1.3.1:4.8.3.4.2`）。M3 的放法仍然合法。
6. **`md_compat`。** `md_compat = 1` 允许最多 6 路对象轨道和 15.1 个 A-JOC 重建对象（表 55，`TS103190-2:v1.3.1:6.3.2.2.3`）。
   本提案的单子流、5 路核心和至多 15 个全带重建对象可用 1。只按对象轨道数计算，7 路和 9 路核心的最低等级分别为 2 和 3，还须核对完整 presentation 的重建对象数。
   20.1 个对象超出 0–3 各档的上限，本版规范下只能写 7，即不限。
7. **A-SPX 的频带。**
   - 主表由 `aspx_master_freq_scale`、`aspx_start_freq` 和 `aspx_stop_freq` 从模板表中截取
     （表 190、表 191，伪代码 67，`TS103190-1:v1.4.1:5.7.6.3.1.1`）。
   - 交叉子带 `sbx` 再由 3 位的 `aspx_xover_subband_offset` 在主表内上移（伪代码 68，`TS103190-1:v1.4.1:5.7.6.3.1.2`）。
   - 取高分辨率模板、`aspx_start_freq = 7`、`aspx_stop_freq = 0` 时，主表覆盖子带 40–62，共 8 组。
     偏移取 7 得到 `sbx = 59`。48 kHz 下子带 59–61 对应 `[22125, 23250)` Hz。
8. **A-SPX 的量化与码本。** 包络反量化为 `64 × 2^(qscf / a)`，噪声为 `2^(6 − qscf_noise)`
   （伪代码 82、83，`TS103190-1:v1.4.1:5.7.6.3.5`）。两者都用 Huffman 差分编码。
   码本只在 Part 1 随附的 `ts_103190_tables.c` 中，`tools/gen_spec_tables.py` 已读取这份文件生成 ASF 码本。
9. **A-SPX 的延迟。**
   - 长帧时，A-SPX 的 HF 生成器延迟 `ts_offset_hfgen = 6` 个时隙，即 384 个采样（表 192，`TS103190-1:v1.4.1:5.7.6.3.2`）。
   - 5.7.1 规定 QMF 合成消费延后 6 个时隙的数据。48 kHz、每帧 2048 个采样时，表 188 给出帧对齐量 `d_pcm = 352`、控制延迟 `d_ctrl = 1` 帧（`TS103190-1:v1.4.1:5.6.2`、`TS103190-1:v1.4.1:5.7.1`）。
   - 对本提案使用的帧长和工具组合，端到端延迟与 A-JOC 参数窗取自下文的脉冲和系数切换实测。

### Dolby 码流的实测

这 12 份 A-JOC 样本均采用动态核心、长帧 A-SPX 和独立 LFE。用 MediaInfoLib 26.01 核对 `dac4`，全部写 `b_presentation_core_differs = 0`，该分支直接进入 `b_presentation_filter`，省略 `b_presentation_core_channel_coded`。[逐文件字段与 SHA-256](../verification/m4-controls-6a9f915.json)

| Dolby 样本 | 数量 | 核心全带信号数 | 完整模式 | `md_compat` |
| --- | ---: | --- | --- | ---: |
| DME L3，768 kbps | 1 | 7 | 15 个全带对象加 LFE | 3 |
| 清单中的其余 A-JOC 样本 | 11 | 5、7、9 或 11 | 20 个全带对象加 LFE | 4 |

- **对象分配。** 核心与完整模式的 `bed_dyn_obj_assignment()` 都是 `b_dyn_objects_only = 1`。有 LFE 时对象 0 为 LFE，
  其余为连续编号的动态对象。
- **核心网格。** 核心对象的位置在全时长内不变，按核心宽度取固定模板。
  - 5 点模板为 `(0, 0, 0)`、`(62, 0, 0)`、`(31, 0, 0)`、`(0, 62, 0)`、`(62, 62, 0)`，即前方 L、R、C 和房间的两个后角
    （`macindecode-ac4-metadata` 中的 `GRID_5`）。
  - 7、9、11 点模板在此基础上增加高度点或侧后点。
  - 在五点核心的多频探针中，侧环绕与后环绕落到同一后方对象对。完整模式保留创作对象的身份与运动。[固定核心网格的样本记录](https://github.com/SakuzyPeng/MacinDecode-AC4-Core/blob/15f2975af79488daf8d64a5010f6f91d20b6519d/docs/TEST_VECTOR_STRATEGY.md#L776-L795)
- **交叉子带。** 已测的 768 kbps 和 1500 kbps 示例分别出现 `sbx = 36`（13.5 kHz）和 50。另有一份 128 kbps 探针为 34。
- **其他信令。** Dolby 样本另带 OAMD 子流。上表两组的 codec string 分别为 `ac-4.02.01.03` 和 `ac-4.02.01.04`。后者的 `md_compat = 4` 在 v1.3.1 中是保留值。

#### 核心 trim 的布局与对象信令

12 份样本在 **5.1 输出布局**上都通过公共 OAMD 关闭 trim。两套解析器逐帧核对了 1140 帧，公共 trim 共传输 65 次。
在生效的 `global_trim_mode = 2` 配置中，索引 1、2、4、7 关闭 trim，索引 0、3、5、6、8 使用默认 trim。
5.1 对应索引 1，实际传输 `b_default_trim = 0`、`b_disable_trim = 1`。立体声对应索引 0。
核心的 10252 个全带对象块和 1140 个 LFE 块均显式写 `b_obj_trim_disable = 0`。
位字段与布局映射分别见 `TS103190-2:v1.3.1:6.3.9.10`、`TS103190-2:v1.3.1:6.3.9.11.1` 和 `TS103448:v1.1.1:5.3.2` 表 7。

在 256 kbps 五点核心样本上，交换公共配置 0 和 1 的编码，让 5.1 使用默认 trim，同时保持字段总位数和音频载荷一致。
DRP 4.3.0.19350 以核心模式渲染到 5.1，在输出采样 `[12000, 84000)` 内，Ls、Rs 的 RMS 电平相对原文件各低 3.00 dB。
再将两个后角对象逐块设为 `b_obj_trim_disable = 1`，六个声道各 96001 个 PCM16 采样与原文件逐采样相同。[逐文件读回、四组 DRP 对照与复跑来源](../verification/m4-core-trim-e59b2b3.json)

### 受控码流复测

以下对照使用 48 kHz、每帧 2048 个采样的动态五点核心，完整模式重建一个中置对象。DRP 版本为 4.3.0.19350。各输入的构造、哈希、解码选项与测量值见[复测记录](../verification/m4-controls-6a9f915.json)。

| 对照 | 测量结果 |
| --- | --- |
| 五点核心的路序与 trim | 在各核心声道分别放置一个脉冲，动态核心各对象逐块关闭 trim。DRP 核心模式输出 5.1 时，L、R、C、Ls、Rs 五组均与静态 M3 对照逐采样相同。 |
| 总延迟与 dry 切换 | 静态 SIMPLE、动态 SIMPLE 和动态 A-SPX（`sbx = 59`）使用相同的核心谱。输入 23552、23744 处的脉冲在未裁剪同步帧完整解码的 26944、27136 处达峰，三者均为 `D = 3392`。第 12 帧切换 dry 与全程开启两组的峰值比分别为 6319/12303 和 12289/12289，三种写法在各自对照中 PCM16 逐采样相同。 |
| 依赖帧的两份 OAMD | 第 12 帧核心块在采样 0，上混块在采样 32。共用子流帧标志时，中置对象保持在 (31, 0, 0)。若核心单独按 I 帧省略标志，26 帧仍可解析，但该帧的上混位置变成 (0, 18, 0)，一个 A-JOC 数据点也被读成零个。 |
| A-SPX 高频包络 | 固定噪声索引 12，仅把信号包络索引从 0 改为 32。ICLForge 的独立全带对象输出在子带 59–61 的能量上升 48.1648 dB。DRP 两次完整解码的 PCM16 逐采样相同。 |
| MP4 的两种 `core_differs` 写法 | 固定 26 帧动态 SIMPLE 的载荷、样本表和 `channelcount = 2`。MediaInfo 分别读回 1 后接 0，以及 0 后省略条件位。DRP 两次输出均为每声道 53184 个采样，逐采样相同。 |

## 决策

1. **路线。** M3 的静态路径用作回归基线。ADR-0008 后续扩展列出的去相关器、LFE、位置渐变和码率优化，拟在动态核心上实现。

2. **M4-1：5 点固定网格的动态下混，仍用 SIMPLE。**
   - **TOC。**
     - `b_static_dmx = 0`，`n_fullband_dmx_signals_minus1 = 4`。
     - 核心和完整模式的 `bed_dyn_obj_assignment()` 都写 `b_dyn_objects_only = 1`。
     - `b_lfe = 0`，LFE 留到第 4 条。上混对象数为 1–15，`md_compat = 1`。OAMD 公共数据放在 TOC，两份定时和动态数据放在音频子流。
     - 帧内 presentation 的 `pres_ch_mode` 和 `pres_ch_mode_core` 均为 −1。按本子集的缺省响度设置，`custom_dmx_data()` 省略静态 5.0 核心的 `b_stereo_dmx_coeff`，`loud_corr()` 只写 `b_obj_loud_corr = 0`，省略两个核心 `b_loud_comp` 位。结构检查须读到字段边界，当前的零填充可使两种 presentation 字节相同（`TS103190-2:v1.3.1:6.2.9.1`、`TS103190-2:v1.3.1:6.2.9.2`）。
   - **核心对象。**
     - 5 个动态对象依次放在上述五点网格，位置固定，增益均为 0 dB。
     - 下混增益不改，仍按 ADR-0008 第 5 条用表 A.3 计算五路声像。侧后与后方的对象因此只落到后方一对，与 Dolby 的折叠方式一致。
     - 在 5.1 输出上，两个后角点与表 A.3 的 Ls、Rs 渲染结果相同。
   - **`var_channel_element()`。**
     - `var_codec_mode = SIMPLE`。
     - 按伪代码 14a，第一个 `two_channel_data()` 载后方一对；`var_coding_config = 0` 之后，第二个载 L、R，`mono_data(0)` 载 C。
       这样 `Qin_AJOC` 仍按 L、R、C、后左、后右排列，dry 矩阵的列序与 M3 相同。
     - 复用 5.X 声道元素已有的 `two_channel_data()` 和 `mono_data()` 写法。
     - 核心 OAMD 的对象按 `Qin_AJOC` 的顺序对应。DRP 的五个锚点脉冲已逐通道核对这一映射。
   - **`audio_data_ajoc`。**
     - `b_some_signals_inactive = 0`，`b_dmx_timing = 1`。核心在每帧采样 0 写一个零时长斜坡的绝对块，逐对象关闭 trim，随后写 `b_oamd_extension_present = 0`。这一工程选择用于对照 M3 的 5.1 电平，在立体声输出上也会旁路 trim。上混使用 M3 的 dry 参数和元数据排块，写 `b_umx_timing = 1`。[Dolby 样本按布局设置 trim 的实测](#核心-trim-的布局与对象信令)
     - 写 TOC 前按两份排块共同确定 `b_audio_ndot`。两侧都能从帧首独立建立状态时取 1，任一侧依赖历史时取 0。该值传给两次 `oamd_dyndata_single()`，本单音频子流配置的 `b_iframe_global` 也取该值。
       依赖帧中，每个对象的首块写绝对属性时，将 `b_basic_info_reuse`、`b_render_info_reuse`、`b_render_info_partial_reuse` 和 `b_diff_pos_coding` 显式写为 0。核心位置固定时也要写这四位（`TS103190-2:v1.3.1:6.2.8.3`、`TS103190-2:v1.3.1:6.2.8.5`、`TS103190-2:v1.3.1:6.2.8.7`）。
   - **MP4。** 样本条目沿用 `channelcount = 2`。本提案的 presentation DSI 采用表 E.11 的规范写法，`b_presentation_core_differs = 1` 后写 `b_presentation_core_channel_coded = 0`。子流 DSI 写 `b_static_dmx = 0`、`n_dmx_objects_minus1 = 4` 和 `n_umx_objects_minus1 = n_fullband_upmix_signals − 1`。读回上述 Dolby 样本时预期 `core_differs = 0` 且省略核心声道标志。两种写法的 DRP 对照见上表。[ADR-0006 的互操作取值](0006-mp4-channel-signaling.md#取值依据)
     - M3 的 `write_ajoc_mp4` 通过 `ajoc_sample_info` 按静态布局读取对象数，重建完整 TOC 并核对载荷边界。对照中的动态首帧返回 `InvalidObjectToc { index: 0 }`。M4 需按轨道声明的核心配置逐样本解析 TOC，核对静态/动态标志、动态核心路数与分配、上混对象数、子流长度及载荷边界，再按帧独立标志生成同步样本表。
   - **验收。**
     - 用编码器生成码流，逐帧对照 M3 的五路核心谱和 dry 索引。在相同输入和播放器设置下，比较 DRP 完整模式和 5.1 核心模式各自的 PCM16，五个锚点须逐采样一致。对象本体用 ICLForge 独立复核。
     - 加入核心和上混首块分别在采样 0、32 的依赖帧。逐位读回两份 OAMD 和中间的 A-JOC 参数，核对两侧位置和数据点数。将核心误写成独立帧的负对照须检出位置或参数错误。从 MP4 的 `stss` 入口定位时，两侧首块均须能独立读回。
     - MP4 分别覆盖合法静态轨、合法动态轨和同一轨中途改变核心配置或上混对象数的用例，后者须报告首个不匹配样本。对自产动态轨和 Dolby 256 kbps 样本分别按各自 DSI 写法读回拓扑、对象分配与核心位置。MacinDecode 的 SIMPLE 结构读回已在受控流上贯通两份 OAMD，可作额外交叉对照。

3. **M4-2：最小 A-SPX。** 在 M4-1 的基础上改为 `var_codec_mode = ASPX`，继续使用无 LFE、仅 dry 矩阵、无活动对话增强的五点核心。
   - **配置。**
     - I 帧在 `var_channel_element()` 中写一份公共 `aspx_config()`，取 `aspx_master_freq_scale = 1`、`aspx_start_freq = 7`、`aspx_stop_freq = 0`（表 50，`TS103190-1:v1.4.1:4.2.12.1`）。
     - 同一 I 帧的两个 `aspx_data_2ch()` 和一个 `aspx_data_1ch()` **各在元素开头写一次** 3 位的 `aspx_xover_subband_offset = 7`。依赖帧省略该字段，各元素沿用自己最近 I 帧的值。三个元素均得到 `sbx = 59`（表 51、52，`TS103190-1:v1.4.1:4.2.12.2`、`TS103190-1:v1.4.1:4.2.12.3`）。
     - 使用 FIXFIX 单包络，双声道取独立电平（`aspx_balance = 0`），从 I 帧独立建立包络和噪声的差分参照。关闭正弦添加、TNA、FIC/TIC 交织和压扩。核心 ASF 编码 `sbx` 以下的频带。
   - **包络与噪声。** 由输入在 A-SPX 频段内的 QMF 信号估计，再分别量化。FIXFIX 单包络的信号级差为 `10 log10(2)/2 ≈ 1.505` dB（表 51、52 和伪代码 82）。用不同输入电平检验估计器的输出。
   - **码本。** 扩展 `tools/gen_spec_tables.py`，从 Part 1 随附文件生成 A-SPX 码本，沿用现有的码表核对方法。
   - **时间。** 48 kHz、2048 采样、无 LFE 时，两种动态核心在 DRP 的未裁剪输出均取 `D = 3392`。MP4 编辑列表呈现 `[3392, 3392 + N)`，其中 N 为输入采样数。第 k 帧的 dry 参数窗始于 `k × 2048 − 736`，沿用 ADR-0008 的六时隙模型。
     用写帧器复现上表的 dry 切换，两个峰值比与六时隙模型预测值 0.513697、0.999991 的绝对差均须小于 0.002。再用编码器输出核对同步帧的两个峰位，以及 MP4 裁剪后主峰是否回到各自的输入采样。
   - **验收。**
     - 结构层分别读回三个元素在 I 帧的偏移和依赖帧的包络边界，并从下一个 I 帧重新开始解析。低于交叉频率的波形沿用 M1、M3 判据，DRP 核对其已标定的 18 kHz 以下频段和整条流的解码状态，18 kHz 至交叉频率用独立全带输出核对。
     - 高频用 ICLForge 的独立全带对象 PCM。先复跑固定索引对照，在采样 `[8000, 18000)` 取 10000 点 Hann 窗，对 `[22125, 23250)` Hz 的 FFT 频点求能量和。`qscf_noise = 12`、信号索引 0 和 32 两档的能量差应为 `10 log10(2¹⁶) = 48.1648` dB，工程容差 ±0.10 dB。把高档改写成低档，保持预期值，须检出错误。
     - 编码器另测一个中置 0 dB 对象。用带限噪声同时激励低频复制源和高频目标带，选取至少两个可表示且未饱和的稳态电平。用独立 QMF 分析计算输入的目标能量，先固定 PCM 与 QMF 的绝对标度、稳态窗及预期量化索引，再核对码流读回值。全带对象输出在相应对齐窗口的带内能量与输入参照相差至多一个信号量化步长。这是本子集的工程门限。MacinDecode 可在已有独立参照的输入上用固定版本交叉解码。

4. **之后的工作（本决定不展开）。**
   - 扩展包络估计和更低的交叉频率（已测 768 kbps 示例为 13.5 kHz）。扩展频段沿用能量与包络验收，再评估感知质量。
   - LFE：先定 ADR-0005 边界帧的验收口径；LFE 对象走 `object_info_block()` 的非动态分支。
   - 7 点、9 点网格，以及相应的 `md_compat`。
   - OAMD 子流和去相关器。

## 后果

- M4-1 可复用 M3 的声像、QMF 分析、dry 估计和核心谱编码。写帧器要传递两份 OAMD 共用的帧标志，轨道写入器要能区分静态和动态 TOC。
- M4-2 新增 A-SPX 配置、逐元素数据、包络估计和码本。22 kHz 以上的独立能量对照用于验收信令和电平，码率收益与感知质量留给后续配置。
- 在 7.1 及以上布局，两个后角对象的渲染位置须按目标输出布局另行核对。

## 未决问题

- **后续配置的时间对齐。** 加入 LFE 或改变帧长时，需另测 LFE 与 A-SPX 通路的相对延迟、端到端延迟及参数窗。
- **多对象高频输出。** 目前的独立包络复测覆盖一个重建对象。编码器的输入驱动估计、共享核心列和多对象场景仍待上述验收。
- **`md_compat = 4`。** Dolby 的 20.1 码流写的是 4，它在 v1.3.1 中是保留值；本版规范下 20.1 只能写 7（不限），
  两者对解码器选择 presentation 的含义不同。目标预算中的 L4 20+1 采用哪个值，待定。
