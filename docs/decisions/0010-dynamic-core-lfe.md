# ADR-0010：A-JOC 动态核心的独立 LFE

- 状态：Proposed
- 日期：2026-11-29

## 背景

[ADR-0001](0001-independent-encoder-boundary.md) 的目标预算是 L3 15 个、L4 20 个全带信号，另加可选的一路 LFE，[ADR-0002](0002-input-timeline-and-capability-profile.md) 的能力描述照此列出 LFE。M3 和 M4 的码流都写 `b_lfe = 0`。[ADR-0005](0005-5x-channel-element-subset.md) 已实现声道式 5.1 的 LFE：`mono_data(1)` 至多传 7 个比例因子带，编码前做带外功率预检。该决定把 LFE 首尾帧的验收口径留给后续决定，[ADR-0008](0008-restricted-ajoc-subset.md) 和 [ADR-0009](0009-mainstream-ajoc-route.md) 第 4 条也要求先定这一口径，再扩展 LFE。

ADR-0009 读回的 12 份 Dolby A-JOC 样本都带独立 LFE。核心与完整模式都写 `b_dyn_objects_only = 1`，对象 0 为 LFE。核心 OAMD 的 1140 个 LFE 块都显式写 `b_obj_trim_disable = 0`。[样本实测](0009-mainstream-ajoc-route.md#dolby-码流的实测) · [核心 trim 记录](0009-mainstream-ajoc-route.md#核心-trim-的布局与对象信令)
同一决定的固定帧长探针在五点动态核心上比较了有无 LFE 的码流。在 DRP 4.3.0.19350 上，加入 LFE 前后中置 PCM 逐采样相同，SIMPLE 与 A-SPX 两种核心的 LFE 输出也逐采样相同。LFE 与中置共用输入采样原点。20、60、120、200 Hz 的 LFE 相位延迟随频率变化，数值与 ADR-0005 的 5.1 实测相同。[LFE 与固定帧长的时间对齐](0009-mainstream-ajoc-route.md#lfe-与固定帧长的时间对齐)

本决定在 M4 的动态五点核心上加入一路 LFE，记为 M5，并定下 LFE 边界帧的验收口径。

## 依据

1. **TOC。** `ac4_substream_info_ajoc` 的首位是 `b_lfe`（`TS103190-2:v1.3.1:6.2.1.9`）。A-JOC 的 LFE 属于动态对象集合，bed 对象不能含 LFE（`TS103190-2:v1.3.1:6.3.2.8.2`）。`bed_dyn_obj_assignment` 的各种 bed 写法都跳过 LFE 声道（`TS103190-2:v1.3.1:6.2.1.10`）。
2. **`audio_data_ajoc`。**（`TS103190-2:v1.3.1:6.2.3.4`）
   - 动态核心的 `n_dmx_signals = n_fb_dmx_signals + 1`，`is_lfe[0] = 1`。核心 OAMD 按 `n_dmx_signals` 个对象写，LFE 是对象 0。
   - `var_channel_element(b_iframe, n_fb_dmx_signals, b_lfe)` 的路数参数只计全带信号。
   - `ajoc(n_fb_dmx_signals, n_fb_umx_signals)` 只含全带信号。
   - 上混 OAMD 按 `n_umx_signals = n_fb_umx_signals + 1` 个对象写，LFE 同样是对象 0。
3. **`var_channel_element()`。**（`TS103190-2:v1.3.1:6.2.4.4`）
   - `b_has_lfe` 时，先写 `var_codec_mode`；取 A-SPX 时再写 `aspx_config()` 和 `companding_control()`。随后写 `mono_data(1)`，再写全带的声道对和单声道。
   - A-SPX 数据只覆盖全带信号。
   - `mono_data(1)` 的谱前端隐含为 ASF，写 `sf_info_lfe`，`max_sfb[0]` 占 3 位，与 ADR-0005 第 3 条相同（`TS103190-1:v1.4.1:4.2.6.2`、`TS103190-1:v1.4.1:4.2.7.2`）。
4. **A-JOC 的输入与输出。**
   - 伪代码 14a 把 LFE 视为 `Q′in[0]`，全带输入仍按 L、R、C、后左、后右排列（`TS103190-2:v1.3.1:5.7.2.1`）。
   - 伪代码 15 按重建结果中 L、R、C 声道的有无，把 LFE 插回输出（`TS103190-2:v1.3.1:5.7.2.3`）。本子集只重建动态对象，不含这三个声道，所以 LFE 插在第 0 位，与上混 OAMD 的 `is_lfe[0]` 一致。
5. **LFE 对象的 OAMD。**
   - `oamd_dyndata_single` 对 LFE 取 `b_dynamic_object = 0`（`TS103190-2:v1.3.1:6.2.8.3`）。
   - `object_info_block` 因此不写渲染信息。依赖帧里只多写 `b_basic_info_reuse`（`TS103190-2:v1.3.1:6.2.8.5`）。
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
   - **TOC 与 `dac4`。** 只把 `b_lfe` 改为 1。其余字段和 `dac4` 沿用 ADR-0009。
   - **`var_channel_element()`。** 编码顺序为 LFE、后方一对、`var_coding_config = 0`、L 与 R、C。LFE 的谱沿用 ADR-0005 第 4 条：
     - 分帧同 M1；
     - 第 7 个比例因子带上沿以后的谱线置零；
     - 按块自适应比例因子量化，上限取配置值。
     - A-SPX 不处理 LFE，核心限带和包络估计都只用于全带信号。
   - **OAMD。**
     - 核心 OAMD 写 6 个对象：对象 0 为 LFE，对象 1–5 依次为 `Qin_AJOC` 顺序的五个核心对象。上混 OAMD 写 N + 1 个对象：对象 0 为 LFE，其后是 N 个上混对象。
     - LFE 的每个块都写 `b_object_not_active = 0` 和缺省基本信息（`b_default_basic_info_md = 1`，即 0 dB），没有渲染信息。
     - per-object trim 与同一份 OAMD 的全带对象相同：逐对象关闭 trim 时写 `b_obj_trim_disable = 1`。这是工程选择，与 M3、M4 为电平对照关闭 trim 的做法一致。Dolby 样本写的是 0，二者的差别由第 6 条的 trim 对照核对。
   - **帧标志。** `b_audio_ndot` 的判定不变。依赖帧中，LFE 首块显式写 `b_basic_info_reuse = 0`。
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
   - 适用范围：本口径用于 M5，也用于在本阶段复测 ADR-0005 的 300 Hz 用例。ADR-0005 已记录的结果仍按其原门限保留。
   - 未采用的方案：把预检改为按首尾补零分析，由此拒绝首尾不渐变的输入。这会因输入无法控制的边界而拒绝编码，也会改变 5.1 子集已验收的行为。
6. **验收。**
   - **结构。**
     - 写帧器复现 [固定帧长时序记录](../verification/m4-lfe-frame-timing-e59b2b3.json) 中索引 13 的五条带 LFE 码流的 SHA-256：SIMPLE 与 A-SPX 各有 always 和 step 两种，另有一条 A-SPX 的时隙 1 起点流。
       - 该记录给出了脉冲、高斯、稳态正弦、七个门控脉冲和比例因子 126。
       - 如果这些信息不足以确定逐帧谱，用本地归档的复跑脚本给出谱或原始帧后再核对。LFE 块的 trim 位也以这一对照为准。
     - 独立工具读回以下内容：
       - `b_lfe = 1` 和 `dac4`；
       - 两份 OAMD 的对象数，以及对象 0 走非动态分支；
       - LFE 的 `mono_data(1)` 在 I 帧和依赖帧中的位置，SIMPLE、A-SPX 两种写法各测一次；
       - 从每个 `stss` 入口重新开始解析。
     - 负对照：上混 OAMD 少写 LFE 对象时，结构读回须检出错误。
   - **全带不变。** 五锚点、同带双对象和 15 对象场景各编码一次有 LFE 和无 LFE 的版本，LFE 取 60 Hz 正弦。
     - DRP 完整模式和 5.1 核心模式下，L、R、C、Ls、Rs 均须逐采样相同。
     - ICLForge 的全带对象 PCM 也须逐采样相同。
     - LFE 输出须在 DRP 完整与核心两种模式之间逐采样相同，在 SIMPLE 与 A-SPX 两种核心之间也须逐采样相同。
   - **时间。** LFE 用 ADR-0005 的高斯脉冲（σ = 127 个采样，峰值 0.5），在两种封装上核对。DRP 同步帧沿用 `D = 3392`，首峰位置应与 ADR-0005 的 5.1 对照相同。ICLForge 的 LFE 对象峰位单列。
   - **音频。**
     - 输入：ADR-0005 实际编码的五种 LFE 输入，即 60、100、200 Hz 正弦，20–250 Hz 带限粉噪和 300 Hz 整周期余弦。
     - 负对照：首尾渐变的 300 Hz 正弦和 997 Hz 正弦，两档上限都须在第 0 帧的预检中被拒绝。
     - 判据：ADR-0005 的门限和上述第 5 条的边界帧口径，两档上限 136 和 160。
     - 解码：DRP 输出 5.1 的 LFE 声道，ICLForge 输出 LFE 对象。
     - 只有 LFE 发声时，DRP 的五个全带声道须为数字零。
     - 逐帧读回 `max_sfb[0] ≤ 7`，且第 28 条谱线起没有非零量化值。
   - **trim 对照。** 两条码流只在 LFE 块的 `b_obj_trim_disable` 上取 0 和 1，其余相同。DRP 输出 2.0 和 5.1 时都须逐采样相同。本仓库的 OAMD 公共数据不写 trim 配置，这两种布局的默认 trim 上限分别为 −4.5 和 −3 dB。
   - **确定性。** macOS arm64 与 Linux x86_64 上，编码器输出的两种封装逐字节相同。
7. **之后的工作（本决定不展开）。**
   - LFE 增益事件，以及静态核心的 5.1。
   - 7 点、9 点网格及相应的 `md_compat`，届时一并计入 LFE。
   - OAMD 子流、去相关器、更低的交叉频率。

## 后果

- 写帧器：在 TOC 写 `b_lfe`，在 `var_channel_element()` 插入 LFE，并为 OAMD 写入器增加非动态对象的分支。核心与上混 OAMD 的对象序号都后移一位。
- 编码器：把 5.1 编码器里的 LFE 预检、谱线截断和量化抽成公共部分，供 A-JOC 编码器复用。
- 封装器：读取 TOC 时增加 LFE 一致性检查。`dac4` 不变。
- 第 5 条也决定了 ADR-0005 的 300 Hz 用例此后按什么口径复测。

## 未决问题

- **非 5.1 输出中的 LFE。** 动态核心不写 `b_lfe_mixinfo`，输出 2.0 等布局时 LFE 的去向由渲染器决定。本阶段只验收 5.1 输出，2.0 只用于 trim 对照。
- **LFE 控制流的谱构造。** 如果第 6 条的五条码流不能由记录单独确定，需要复跑脚本补全构造，再登记逐帧来源。
