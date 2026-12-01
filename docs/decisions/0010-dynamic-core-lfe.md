# ADR-0010：A-JOC 动态核心的独立 LFE

- 状态：Proposed
- 日期：2026-11-29

## 背景

[ADR-0001](0001-independent-encoder-boundary.md) 的目标预算是 L3 15 个、L4 20 个全带信号，另加可选的一路 LFE，[ADR-0002](0002-input-timeline-and-capability-profile.md) 的能力描述照此列出 LFE。M3 和 M4 的码流都写 `b_lfe = 0`。[ADR-0005](0005-5x-channel-element-subset.md) 已实现声道式 5.1 的 LFE：`mono_data(1)` 至多传 7 个比例因子带，编码前做带外功率预检。该决定把 LFE 首尾帧的验收口径留给后续决定，[ADR-0008](0008-restricted-ajoc-subset.md) 和 [ADR-0009](0009-mainstream-ajoc-route.md) 第 4 条也要求先定这一口径，再扩展 LFE。

ADR-0009 读回的 12 份 Dolby A-JOC 样本都带独立 LFE。核心与完整模式都写 `b_dyn_objects_only = 1`，对象 0 为 LFE。核心 OAMD 的 1140 个 LFE 块都显式写 `b_obj_trim_disable = 0`。[样本实测](0009-mainstream-ajoc-route.md#dolby-码流的实测) · [核心 trim 记录](0009-mainstream-ajoc-route.md#核心-trim-的布局与对象信令)
同一决定的固定帧长探针在五点动态核心上比较了有无 LFE 的码流。在 DRP 4.3.0.19350 上，加入 LFE 前后中置 PCM 逐采样相同，SIMPLE 与 A-SPX 两种核心的 LFE 输出也逐采样相同。LFE 与中置共用输入采样原点。20、60、120、200 Hz 的 LFE 相位延迟随频率变化，数值与 ADR-0005 的 5.1 实测相同。[LFE 与固定帧长的时间对齐](0009-mainstream-ajoc-route.md#lfe-与固定帧长的时间对齐)

本提案在 M4 的动态五点核心上加入一路 LFE，记为 M5。首尾补零造成的带宽损失和对象渲染器起播时的路由偏差分别用带限参照与预卷对照核查。

## 依据

1. **TOC。** `ac4_substream_info_ajoc` 的首位是 `b_lfe`（`TS103190-2:v1.3.1:6.2.1.9`）。A-JOC 的 LFE 属于动态对象集合，bed 对象不能含 LFE（`TS103190-2:v1.3.1:6.3.2.8.2`）。`bed_dyn_obj_assignment` 的各种 bed 写法都跳过 LFE 声道（`TS103190-2:v1.3.1:6.2.1.10`）。
2. **`audio_data_ajoc`。**（`TS103190-2:v1.3.1:6.2.3.4`）
   - 动态核心的 `n_dmx_signals = n_fb_dmx_signals + 1`，`is_lfe[0] = 1`。核心 OAMD 按 `n_dmx_signals` 个对象写，LFE 是对象 0。
   - `var_channel_element(b_iframe, n_fb_dmx_signals, b_lfe)` 的路数参数只计全带信号。
   - `ajoc(n_fb_dmx_signals, n_fb_umx_signals)` 只含全带信号。
   - 上混 OAMD 按 `n_umx_signals = n_fb_umx_signals + 1` 个对象写，LFE 同样是对象 0。
3. **`var_channel_element()`。**（`TS103190-2:v1.3.1:6.2.4.4`）
   - 先写 `var_codec_mode`。本子集有五个全带信号，取 A-SPX 时仅 I 帧写 15 位 `aspx_config()`，I 帧和依赖帧都写 `companding_control(5)`。SIMPLE 直接进入声道数据。
   - `b_has_lfe = 1` 时，声道数据从 `mono_data(1)` 开始，随后写全带的声道对和单声道。
   - A-SPX 数据只覆盖全带信号。
   - `mono_data(1)` 的谱前端隐含为 ASF，写 `sf_info_lfe`，`max_sfb[0]` 占 3 位，与 ADR-0005 第 3 条相同（`TS103190-1:v1.4.1:4.2.6.2`、`TS103190-1:v1.4.1:4.2.7.2`）。
4. **A-JOC 的输入与输出。**
   - 伪代码 14a 把 LFE 视为 `Q′in[0]`，全带输入仍按 L、R、C、后左、后右排列（`TS103190-2:v1.3.1:5.7.2.1`）。
   - 伪代码 15 按重建结果中 L、R、C 声道的有无，把 LFE 插回输出（`TS103190-2:v1.3.1:5.7.2.3`）。本子集只重建动态对象，不含这三个声道，所以 LFE 插在第 0 位，与上混 OAMD 的 `is_lfe[0]` 一致。
5. **LFE 对象的 OAMD。**
   - `oamd_dyndata_single` 对 LFE 取 `b_dynamic_object = 0`（`TS103190-2:v1.3.1:6.2.8.3`）。
   - 活动 LFE 的 `object_info_block` 只传基本信息和可选的附加表数据。`b_no_delta = b_iframe && block_index == 0`，仅 I 帧每个对象的第 0 块省略 `b_basic_info_reuse`（`TS103190-2:v1.3.1:6.2.8.3`、`TS103190-2:v1.3.1:6.2.8.5`）。
   - `add_per_object_md` 不写 `b_ext_prec_pos`（`TS103190-2:v1.3.1:6.2.8.10`）。
6. **封装。**
   - 子流 DSI 的 `n_dmx_objects_minus1` 和 `n_umx_objects_minus1` 分别等于 `n_fullband_dmx_signals_minus1` 和 `n_fullband_upmix_signals − 1`，不计 LFE（`TS103190-2:v1.3.1:E.11`）。
   - 对象 presentation 的 DSI 没有 LFE 字段（`TS103190-2:v1.3.1:E.10`）。
   - 因此 `dac4` 与 M4 相同。
7. **`md_compat`。**
   - 表 55 的 track 数不计 `mono_data()` 中置 `b_lfe` 的 LFE（`TS103190-2:v1.3.1:6.3.2.2.3`）。五点核心仍为 5 个 track。
   - 至多重建 15 个全带对象加 LFE，`md_compat = 1` 的上限 15.1 仍够用。
8. **presentation。**
   - 只要有动态核心，伪代码 26 就给出 `pres_ch_mode_core = −1`（`TS103190-2:v1.3.1:6.3.3.1.28`）。
   - `b_pres_has_lfe` 也由 `pres_ch_mode_core` 判定（`TS103190-2:v1.3.1:6.3.3.1.31`）。
   - 所以 `custom_dmx_data()` 和 `loud_corr()` 的写法与 M4 相同。

## 决策

1. **范围。**
   - 在 ADR-0009 M4-1 和 M4-2 的动态五点核心上写 `b_lfe = 1`，SIMPLE 和最小 A-SPX 两种核心写法都支持。
   - 上混 1–15 个全带对象，`md_compat = 1`。
   - LFE 只有一路，固定 0 dB，没有增益事件。
   - 静态核心不加 LFE，仍为 5.0 回归基线。
2. **码流。**
   - **TOC 与 `dac4`。** 在 `ac4_substream_info_ajoc` 中置 `b_lfe = 1`，全带路数和对象分配沿用 ADR-0009。`dac4` 取同一全带拓扑的 M4 值，TOC 的子流长度按实际载荷填写。
   - **`var_channel_element()`。** 编码顺序为 LFE、后方一对、`var_coding_config = 0`、L 与 R、C。LFE 的谱沿用 ADR-0005 第 4 条：
     - 分帧同 M1；
     - 第 7 个比例因子带上沿以后的谱线置零；
     - 按块自适应比例因子量化，上限取配置值。
     - A-SPX 不处理 LFE，核心限带和包络估计都只用于全带信号。
   - **OAMD。**
     - 核心 OAMD 写 6 个对象：对象 0 为 LFE，对象 1–5 依次为 `Qin_AJOC` 顺序的五个核心对象。上混 OAMD 写 N + 1 个对象：对象 0 为 LFE，其后是 N 个上混对象。
     - LFE 的每个块都写 `b_object_not_active = 0` 和缺省基本信息（`b_default_basic_info_md = 1`，即 0 dB），没有渲染信息。
     - 两份 OAMD 的 LFE 块均显式关闭 trim，写 `b_add_table_data = 1`、`add_table_data_size_minus1 = 0` 和附加字节 `0x80`（`b_obj_trim_disable = 1`，`b_headphone = 0`）。这是与 M3、M4 全带对象一致的电平对照设置。Dolby 样本显式写 0，见第 6 条的 trim 对照。
   - **帧标志。** 核心与上混 OAMD 共用 `b_iframe = b_audio_ndot`。I 帧中 LFE 的第 1 块起，以及依赖帧的每一块，都先写 `b_basic_info_reuse = 0`，再写 `b_default_basic_info_md = 1`。块号从 0 起算。
3. **MP4。**
   - 轨道声明是否含 LFE。`write_ajoc_mp4` 逐样本读出 TOC 的 `b_lfe`，与声明不符时报告首个不符的样本。
   - 样本条目沿用 `channelcount = 2`。
4. **编码器输入。**
   - 可选一路与对象等长的 48 kHz LFE PCM，满幅尺度与对象相同。例程场景文件用一行 `lfe FILE.wav` 指定，至多一行。
   - LFE 预检沿用 ADR-0005 第 4 条的端点镜像延拓和 1% 带外功率上限，超限时报告帧号。
   - 未形成实际用例前，仍不冻结库的输入 API。
5. **LFE 边界帧的验收口径。**
   - 现状：输入帧 j（采样 `[2048 j, 2048 j + 2048)`）由第 j、j + 1 个长块重叠相加得到。重建用到首尾补零的长块时，该帧记为边界帧，即首帧和末尾一到两帧。
   - 问题：端点镜像延拓的预检有意不把输入首尾的跳变算作带外功率，而编码器实际传输的是补零后的跳变。其中 28 条谱线以外的成分，任何编码写法都传不了。
     - ADR-0005 的 300 Hz 整周期余弦预检最大带外占比为 0.121%，首尾两帧却低于 20 dB。
     - 不量化的 28 线截断已经只有 18.31 和 19.79 dB，量化后首尾帧至多再降 0.06 dB。
   - 口径：边界帧改与「带限参照」比较，其余帧仍与原始 PCM 比较。
     - 带限参照的构造：把输入按编码器分帧首尾补零，逐长块做 KBD 窗 MDCT，保留第 0–27 条谱线，不量化，按规范 IMDCT 重叠相加。
     - 参照不含解码器的 LFE 相位响应。
     - 全程 SNR 按替换后的参照计算。ADR-0005 的门限数值和频带筛选都不变。
     - 参照由测试外的独立程序计算，不与编码器共享代码。
   - 本口径用于 M5。ADR-0005 的原始 300 Hz 声道式码流已用新参照复算，结果见[受控码流复测](#受控码流复测)。原始 PCM 参照的成绩保留在 ADR-0005。
   - 未采用的方案：把预检改为按首尾补零分析，由此拒绝首尾不渐变的输入。这会因输入无法控制的边界而拒绝编码，也会改变 5.1 子集已验收的行为。
6. **验收。**
   - **结构。**
     - 用测试辅助函数复现[固定帧长时序记录](../verification/m4-lfe-frame-timing-e59b2b3.json)中索引 13 的五条带 LFE 历史流。两份 OAMD 的历史 LFE 块均为 `010`（活动、缺省基本信息、无附加表）。其中时隙 1 起点流沿用历史 `ajoc_start_pos = 1`。
     - 正式写帧器取 `ajoc_start_pos = 0`。给它与历史流相同的已编码 ASF 谱位串、比例因子 126 和 dry 参数，按第 2 条写 LFE trim，对 SIMPLE 与 A-SPX 的 always、step 四条流逐条核对[单独登记的 SHA-256](../verification/m5-lfe-controls-8226468.json)。PCM 编码器另按音频判据验收。
     - 用独立工具逐项读回。
       - 核对 TOC 中的 `b_lfe = 1`，以及 MP4 的 `dac4` 与无 LFE 的同拓扑对照逐字节相同。
       - 核对两份 OAMD 的对象数，以及对象 0 走非动态分支。
       - 读回 `mono_data(1)` 的起点、`max_sfb[0]` 和比例因子。从 `audio_data_ajoc` 的首位起算，活动掩码标志取 0。SIMPLE 的 I 帧和依赖帧均在位偏移 2 开始写 LFE。A-SPX 使用 M4-2 的三位压扩控制，对应偏移为 20 和 5。
       - 在上混 OAMD 写两个更新块，LFE 均为活动。I 帧两块在帧内采样 0、32 生效，依赖帧两块在 32、64 生效。逐块读回 I 帧的复用位为「省略、0」，依赖帧为「0、0」，四块都显式写缺省 0 dB。负对照移去 I 帧第二块的复用位，下一位 1 会被读成复用，须由字段读回检出。
       - 从每个 `stss` 入口重新开始解析。
     - 负对照：上混 OAMD 少写 LFE 对象时，结构读回须检出错误。
   - **解码与对齐。** 以下数值用于 48 kHz、帧率索引 13，`N` 为原节目采样数。
     - DRP 4.3.0.19350 的逐采样比较、SNR、静音和 trim 检查都解码完整同步帧。给每条对照流前置两个同拓扑的静音 I 帧，发送节目起始的绝对 OAMD 和相应核心配置，后接原节目音频子流，连续编排序号并重算 CRC。两种渲染模式都从未裁剪输出取 `[7488, 7488 + N)`，其中 `7488 = 2 × 2048 + 3392`。
     - ICLForge 直接解码原节目样本，以对象 PCM 的 `[3361, 3361 + N)` 核对全带对象和 LFE。第 5 条的参照用原始输入构造，所有解码器共用输入采样原点和单位增益。
     - 原样起播另作兼容性对照。DRP 同步帧取 `[3392, 3392 + N)`，原始 MP4 按编辑列表从呈现采样 0 读起，分别记录实际长度、峰位、首尾偏差及全带泄漏。核对 MP4 解复用出的每个 raw 帧与同步帧载荷一致，再按上述窗口比较。两帧预卷仅用于离线实解对照。
   - **全带不变。** 五锚点、同带双对象和 15 对象场景在 SIMPLE 和 A-SPX 下分别编码有 LFE 和无 LFE 的版本，LFE 取 60 Hz 正弦。以下比较均使用上一项规定的节目窗口。
     - DRP 完整模式和 5.1 核心模式下，L、R、C、Ls、Rs 均须逐采样相同。
     - ICLForge 的全带对象 PCM 也须逐采样相同。
     - LFE 输出须在 DRP 完整与核心两种模式之间逐采样相同，在 SIMPLE 与 A-SPX 两种核心之间也须逐采样相同。
   - **时间。** LFE 用 ADR-0005 的高斯脉冲（输入峰位 28800，σ = 127 个采样，峰值 0.5），在两种封装上核对。按各自的时间原点，DRP 的首峰应与声道式 5.1 的 28797 相同。ICLForge 使用上述 3361 采样偏移，单列 LFE 对象峰位。
   - **音频。**
     - 输入：ADR-0005 实际编码的五种 LFE 输入，即 60、100、200 Hz 正弦，20–250 Hz 带限粉噪和 300 Hz 整周期余弦。
     - 负对照：首尾渐变的 300 Hz 正弦和 997 Hz 正弦，两档上限都须在第 0 帧的预检中被拒绝。
     - 判据：ADR-0005 的门限和上述第 5 条的边界帧口径，两档上限 136 和 160。
     - 解码：DRP 输出 5.1 的 LFE 声道，ICLForge 输出 LFE 对象。
     - 只有 LFE 发声时，DRP 两种模式在预卷后的整个节目窗口内，五个全带声道须为数字零。
     - 逐帧读回 `max_sfb[0] ≤ 7`，且第 28 条谱线起没有非零量化值。
   - **trim 对照。** 两条码流只在 LFE 块的 `b_obj_trim_disable` 上取 0 和 1，其余相同。DRP 输出 2.0 和 5.1 时都须逐采样相同。本仓库的 OAMD 公共数据不写 trim 配置，这两种布局的默认 trim 上限分别为 −4.5 和 −3 dB。
   - **确定性。** macOS arm64 与 Linux x86_64 上，编码器输出的两种封装逐字节相同。
7. **之后的工作（本决定不展开）。**
   - LFE 增益事件，以及静态核心的 5.1。
   - 7 点、9 点网格及相应的 `md_compat`，届时一并计入 LFE。
   - OAMD 子流、去相关器、更低的交叉频率。

## 受控码流复测

本节的 A-JOC 探针由测试外程序构造。五锚点的全带音频取自 M4，60 Hz 和 300 Hz 的 LFE 谱取自声道式 5.1 编码器，双块结构对照使用全零谱。输入构造、哈希、解码参数及逐项读数见[复测记录](../verification/m5-lfe-controls-8226468.json)。

- 五锚点加入 60 Hz LFE，DRP 显式 `objects` 模式原样起播时，五个全带声道的差异均落在节目采样 `[746, 1056)` 内。DRP 核心模式和 ICLForge 的五路全带对照均逐采样相同。两帧预卷后，DRP 两种模式各自的五个全带声道均与无 LFE 对照逐采样相同。两种渲染模式之间、SIMPLE 与 A-SPX 之间的 LFE 输出也相同，比较覆盖全部 48000 个节目采样。
- 只有 300 Hz LFE 发声、上限 160 的 SIMPLE 流，DRP 显式模式原样起播时左声道有 312 个非零采样。相对第 5 条的参照，LFE 首帧为 2.24 dB，核心模式为 29.38 dB。两帧预卷后两种模式均为 29.38 dB，五个全带声道均为数字零。ICLForge 原始对象 PCM 按 3361 对齐的全程 SNR 为 34.52 dB，改用 3392 得到 −1.16 dB。
- ADR-0005 原始声道式 300 Hz 码流按新参照计算，上限 136、160 的 DRP 最低帧 SNR 分别为 27.69、27.29 dB，Librempeg 分别为 32.94、32.92 dB，均超过 20 dB。
- 两种核心各有一条双块正对照和一条省去复用位的负对照。ICLForge 的语法跟踪在正例 I 帧的第二个 LFE 块读回 `b_basic_info_reuse = 0`，在负例读回 1。四条流都解出两个对象，每个对象的四个 0 dB 更新都落在对象接口采样 1313、1345、3393、3425。

## M5 实现与自查

`write_dynamic_ajoc_frame` 接收 `DynamicCore { spectra, aspx, lfe }`，按第 2 条在动态五点核心上写 LFE，SIMPLE 和最小 A-SPX 两种写法都支持。原有的 `write_ajoc_frame` 和 `write_aspx_ajoc_frame` 保留，写出的帧不变。
`write_ajoc_mp4` 增加 LFE 声明，按第 3 条逐样本核对 `b_lfe`。`M3Config::lfe` 和例程 `m3_encode` 场景文件中的 `lfe FILE.wav` 选择这一写法。LFE 的预检、28 线截断和量化与声道式 5.1 编码器共用同一实现。
双码表测试核对帧结构和同步流 SHA-256。独立解码器的节目窗口和音频读数见下节。

- **双块对照。**
  - [复测记录](../verification/m5-lfe-controls-8226468.json)中的两条正对照由 `write_dynamic_ajoc_frame` 直接写出，SHA-256 逐字节相同：SIMPLE 为 `aba0d1eb…`，A-SPX 为 `047585b9…`。
  - 两条负对照只在 I 帧中去掉上混 OAMD 第二个 LFE 块的复用位，写帧器写不出这种帧，由测试逐段拼出：SIMPLE 为 `b9ad48fa…`，A-SPX 为 `7ec11971…`。
  - 依赖帧的两块在帧内采样 32、64。`oa_sample_offset` 至多为 31，所以这两块只能写成 `sample_offset = 0`、块偏移因子 1 和 2。
- **位级读回。** 从 `audio_data_ajoc` 的首位起算，SIMPLE 的 I 帧和依赖帧都在位偏移 2 写 LFE；A-SPX 的 I 帧在 20，依赖帧在 5。LFE 的 OAMD 块在 I 帧第 0 块为 15 位的 `0 1 1 0000 10000000`，其余块多一位 `b_basic_info_reuse = 0`，共 16 位。TOC 的 `b_lfe` 在第 63 位。
- **编码器输出。** 用 `tools/check_m3_levels.py` 的五锚点 PCM16 输入，加入 −10 dBFS、60 Hz 的 float32 LFE，比例因子上限 160。
  - 无 LFE 时，SIMPLE 和 A-SPX 两条输出仍等于记录中的 M4 编码器输出：`1de0e440…` 和 `d689b9dd…`。
  - 有 LFE 时，两条输出与记录中由测试外程序插入声道式 5.1 LFE 谱位串得到的码流逐字节相同：`22d6cb79…` 和 `37c03fa8…`。
  - 把末尾的静音 I 帧复制两份放在节目前并重编序号后，四条预卷流与记录的 `0600928a…`、`5902e3db…`、`2e7417da…`、`0df39ae7…` 相同。
  - 例程 `m3_encode` 从 WAV 场景文件得到同样的两条 LFE 码流。
- **另两个全带场景。** [编码器复测记录](../verification/m5-encoder-f2bc20f.json)中的同带双对象 `panned-45-pair` 和 15 对象 `event15` 由测试按 `tools/check_m3_levels.py` 重建。前者取 `panned-45` 的双对象输入；后者把五锚点输入依次重复三次，对象 0 在采样 2081 跳至右前、8193 跳回左前。
  - SIMPLE、A-SPX 加入 60 Hz LFE 前后的 8 条同步流均与记录逐字节相同。
  - 连同五锚点和 300 Hz 的各 4 条，记录中的 16 条同步流都已在 Linux x86_64 上由测试复现。[两种封装的跨平台比对](#m5-跨平台与结构验收)
- **300 Hz 受控流。** 只有 LFE 发声的受控流由测试拼出：五路核心为参考比例因子 126 的零谱，dry 全取 60，LFE 取 ADR-0005 的 float32 偶延拓余弦，比例因子上限 160。同步帧为 `d743fa57…`，预卷流为 `e9bf722e…`，均与记录相同。
  - 编码器对静音中置写的核心比例因子为上限 160，dry 为零增益 50，输出为 `f9e523d6…`，与受控流只差这两处。
  - 编码器入口的回归把同一段 102400 采样的余弦按每批 3000 采样送入 `M3Encoder::push`，由 `finish` 排空。上限 136、160 和 SIMPLE、A-SPX 的四种组合均通过预检，各写出 52 帧，并逐条核对实解过的同步流 SHA-256。
- **MP4。** 带 LFE 的动态核心轨与无 LFE 的同拓扑轨 `dac4` 逐字节相同。样本的 `b_lfe` 与声明不符时返回 `AjocTrackLfeMismatch`，静态核心声明 LFE 时返回 `LfeNeedsDynamicCore`。
- **索引 13 的九条时序对照。** Rust 测试按归档 `vectors.py` 从脉冲、高斯和四频正弦重建每条流的 191 帧。全带脉冲保留前 1888 条谱线，共用的低频段保留前 28 条。比例因子固定为 126，非零带按历史码本 11 分段。测试辅助函数复现五条缺省 LFE trim 的历史流，含时隙 1 起点的 A-SPX 阶跃流。公开写帧器以相同的谱直接复现时隙 0、显式关闭 LFE trim 的四条正式流。各流的 SHA-256 分别与原始记录一致。[五条历史哈希](../verification/m4-lfe-frame-timing-e59b2b3.json) · [四条正式哈希](../verification/m5-lfe-controls-8226468.json)

## M5 编码器输出复测

在 macOS arm64 上用 `m3_encode` 写出同步帧和 MP4，逐样本核对 MP4 解复用得到的 raw 帧与同步帧载荷。DRP 在两个静音 I 帧预卷后从采样 7488 比较，ICLForge 直接解码原节目，从对象 PCM 采样 3361 比较。两种窗口都覆盖完整输入。[输入、码流哈希与逐项读数](../verification/m5-encoder-f2bc20f.json)

- 五锚点、同带双对象和带位置跳变的 15 对象场景各有 48000 个采样，比例因子上限为 160。每个场景分别用 SIMPLE 和 A-SPX 编码，加入 60 Hz LFE 前后，DRP 完整与核心模式各自的五个全带声道、ICLForge 的全部全带对象均逐采样相同。两种 DRP 渲染模式之间、两种核心写法之间的 LFE 也逐采样相同。
- 只有 300 Hz 整周期余弦发声时，按第 5 条的参照比较，上限 136、160 的最低帧 SNR 在 DRP 上分别为 27.69、27.29 dB，在 ICLForge 上分别为 32.94、32.92 dB。两种核心写法结果相同，DRP 五个全带声道和 ICLForge 的中置对象均为数字零。300 Hz 渐变正弦和 997 Hz 正弦在两档上限、两种核心写法下均于第 0 帧被拒绝。
- 输入采样 28800 的高斯脉冲在 DRP 两种模式的预卷同步帧与按编辑列表呈现的 MP4 中都于节目采样 28797 首次达峰。ICLForge 的 LFE 对象从自己的对齐原点计算，峰位为 28800。

## M5 音质与 trim 验收

在 `ccc6717` 上用 macOS arm64 复测。静音中置对象配一路独立 LFE，输入按 ADR-0005 的声道顺序重建为 5.1 WAV 后，逐文件 SHA-256 与该次记录一致。每种输入分别用 SIMPLE、A-SPX 和比例因子上限 136、160 编码。20 条码流在 DRP 4.3.0.19350 的完整、核心两种模式和 ICLForge 对象输出上共得到 60 组读数，全部通过第 6 条的音频判据。DRP 在两帧预卷后从采样 7488 比较，ICLForge 从采样 3361 比较。同一档上限下，两种核心写法在每台解码器上的 LFE PCM 各自逐采样相同，DRP 两种渲染模式的 LFE PCM 也相同。[验收汇总](../verification/m5-quality-trim-ccc6717/summary.json) · [逐码流音质报告](../verification/m5-quality-trim-ccc6717/audio.json)

| LFE 输入 | DRP 最低帧 SNR，上限 136 / 160（dB） | ICLForge 最低帧 SNR，上限 136 / 160（dB） |
| --- | ---: | ---: |
| 60 Hz 渐变正弦 | 29.38 / 27.86 | 68.04 / 39.71 |
| 100 Hz 正弦 | 29.50 / 29.06 | 67.66 / 45.34 |
| 200 Hz 渐变正弦 | 43.71 / 39.87 | 68.79 / 46.56 |
| 20–250 Hz 带限粉噪 | 30.66 / 29.45 | 58.09 / 41.20 |
| 300 Hz 整周期余弦 | 27.69 / 27.29 | 32.94 / 32.92 |

60 组测量中，全程 SNR 最低 28.10 dB，逐帧 SNR 中位数最低 28.02 dB，稳态 RMS 最大绝对偏差为 0.0186 dB。入选的 1/3 倍频程能量误差为 −0.312 至 +0.484 dB。节目窗口内全带输出均为数字零。1200 个编码帧的 LFE 谱位串逐帧等于同输入、同上限的声道式 5.1 对照，最高非零谱线序号为 27。300 Hz 渐变正弦、997 Hz 正弦的 8 个负例均按预期在第 0 帧被拒绝。[ADR-0005 输入与声道式对照](../verification/five-one-audio-1ba0292.json)

**LFE trim。** 五锚点加 −10 dBFS 的 60 Hz LFE，上限 160。ICLForge 逐帧定位核心和上混 OAMD 中对象 0 的 `b_obj_trim_disable`。将这两位从 1 改为 0，核对其余原始帧比特相同，再重算同步帧 CRC。SIMPLE 和 A-SPX 各 26 帧。DRP 的 2.0、5.1 布局分别测完整和核心模式，8 组开关对照中，每声道 48000 个节目采样逐个相同。另将 LFE 输入静音，5.1 的 LFE 声道峰值差为 10426 个 PCM16 单位，2.0 的两个声道仍逐采样相同。[逐布局 trim 报告](../verification/m5-quality-trim-ccc6717/trim.json)

**原样起播。** DRP 核心模式下，20 条流的原始同步帧和 MP4 在各自的节目窗口都与预卷结果相同。显式对象模式下，20 条原始同步帧码流均在起播时出现全带泄漏。300 Hz 余弦、上限 160 的 SIMPLE 流直接起播时，同步帧和 MP4 的 LFE 首帧 SNR 均为 2.24 dB，同步帧左声道有 312 个非零采样，MP4 的五个全带声道均为数字零。[冷启动逐项读数](../verification/m5-quality-trim-ccc6717/cold-start.json)

本地复测脚本保存在 `artifacts/m5-quality-trim-ccc6717.R44MXH/`，三份探针及明细报告的 SHA-256 见验收汇总。

## M5 跨平台与结构验收

在 `66e08f5` 上用 Rust 1.98.0 构建双码表 release 例程 `m3_encode`。macOS arm64 原生程序和 Debian 12.15 AMD64 容器中运行的 Linux x86_64 程序读取同一组 48 kHz WAV 和场景文件。38 个正例各产生一对 AC41 同步流和一对 MP4，76 对文件逐字节相同。五种音质输入的两种封装还逐项匹配 `ccc6717` 的实解记录。[输入与输出 SHA-256](../verification/m5-acceptance-66e08f5/streams.json) · [复跑脚本](../verification/m5-acceptance-66e08f5/replay.py) · [构建环境与复跑命令](../verification/m5-acceptance-66e08f5/summary.json)

| 输入 | 比例因子上限 | SIMPLE 与 A-SPX 共测组合 |
| --- | --- | --- |
| 五锚点、同带双对象、15 对象位置跳变，各测有无 60 Hz LFE | 160 | 12 个正例 |
| 五锚点配静音 LFE，作为 trim 灵敏度对照 | 160 | 2 个正例 |
| 静音中置配五种音质输入 | 136、160 | 20 个正例 |
| 静音中置配高斯脉冲 | 136、160 | 4 个正例 |
| 静音中置配 300 Hz 渐变正弦或 997 Hz 正弦 | 136、160 | 每平台 8 个负例均在第 0 帧被拒绝 |

ffprobe 从 MP4 取出的 1668 个样本逐个等于同步帧载荷，重算全部 AC41 CRC 均相符。4 条 15 对象轨显式列出 96 个 `stss` 入口，每轨的第 3、6 个样本依赖前帧。其余 34 条轨省略 `stss`，1564 个样本均为同步样本。ICLForge 在全部 1660 个入口分别新建解析器，读到下一入口或轨末，逐帧比对的 1,100,998 条语法字段记录与连续解析相同。[逐轨结构读数](../verification/m5-acceptance-66e08f5/structure.json)

32 条带 LFE 的轨道与无 LFE 的同拓扑对照具有相同的 `dac4`。独立工具在 1512 帧中读回了 TOC 的 LFE 标志、核心与上混对象数，以及对象 0 的非动态分支。核心 1512 个、上混 1514 个 LFE 块均显式关闭 trim。SIMPLE 的 I 帧和依赖帧中，LFE 谱均始于位偏移 2，A-SPX 中分别为 20 和 5。LFE 参考比例因子为 121 至 160，最高非零谱线序号为 27。[分帧计数与谱读数](../verification/m5-acceptance-66e08f5/structure.json)

双块正对照复现了原有的两个哈希。分别从 I 帧或依赖帧中省去上混 LFE 对象的两个块，重新封装后，ICLForge 在四个负例中均于改动帧报告音频子流语法越界。高斯脉冲的四个编码组合也重新实解，DRP 两种模式在预卷同步帧与编辑后的 MP4 中都于节目采样 28797 首次达峰，ICLForge 的 LFE 对象峰位为 28800。[缺对象对照与脉冲读数](../verification/m5-acceptance-66e08f5/controls.json)

结合前述音质、全带不变和 trim 读数，M5 动态五点核心的独立 LFE 已通过第 6 条限定的验收。DRP 显式对象模式原样起播的偏差见[冷启动报告](../verification/m5-quality-trim-ccc6717/cold-start.json)。

## 后果

- 写帧器：在 TOC 写 `b_lfe`，在 `var_channel_element()` 插入 LFE，并为 OAMD 写入器增加非动态对象的分支。核心与上混 OAMD 的对象序号都后移一位。
- 编码器：把 5.1 编码器里的 LFE 预检、谱线截断和量化抽成公共部分，供 A-JOC 编码器复用。
- 封装器：读取 TOC 时增加 LFE 一致性检查。`dac4` 不变。
- 第 5 条也决定了 ADR-0005 的 300 Hz 用例此后按什么口径复测。

## 未决问题

- **非 5.1 输出中的 LFE。** 动态核心不写 `b_lfe_mixinfo`，输出 2.0 等布局时 LFE 的去向由渲染器决定。本阶段只验收 5.1 输出，2.0 只用于 trim 对照。
  补充复测中，DRP 以 3.1、Lo/Ro 播放 300 Hz LFE 单听码流时，显式对象模式只在 LFE 声道有信号，核心模式四声道均为零。两种核心写法均复现了这个差异。[各布局的 LFE 路由、起播与 MP4 编辑复测](../verification/m5-routing-52e031c/README.md)
