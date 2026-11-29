# ADR-0009：转向主流 A-JOC 配置：动态下混与最小 A-SPX

- 状态：Proposed
- 日期：2026-11-29

## 背景

M1 至 M3 的子集都使用 SIMPLE codec mode，M3 的核心还是不带 LFE 的静态 5.0。这些子集是为了逐层验证而选的
（[ADR-0001](0001-independent-encoder-boundary.md) 第 3 条、[ADR-0003](0003-minimal-encoding-subset.md)），但在真实素材里找不到。
MacinDecode-AC4-Core 在提交 `15f2975` 记录了 12 条由 Dolby 工具链编出的 A-JOC 码流，它们有以下共同点：

- 全部为 `b_static_dmx = 0` 和长帧 A-SPX，没有 SIMPLE；
- 核心全带信号数随码率取 5、7、9 或 11，已记录的各档都带 LFE；
- 完整模式固定为 20 个对象加 LFE。

依据见该仓库 `docs/ROADMAP.md` 的音频支持矩阵，以及 `docs/TEST_VECTOR_STRATEGY.md` 的 9.2 与 9.2k 两节。

这带来两个后果：

1. 这些罕见路径在设备端是否受支持，没有真实素材可以证明。
2. MacinDecode 显式拒绝 `b_static_dmx = 1`、SIMPLE、channel-based 和 direct-object 四条路径。它的规则不让自建编码器进入测试向量生产链；
   本项目 ADR-0001 第 6 条也规定，不替换其他项目的外部媒体基线。因此它不大可能为本项目的子集补上实现，
   独立交叉只剩 DRP 和 ICLForge 两个。

主流配置上的条件好得多：

- MacinDecode 已经拿 Dolby 码流对照过 DRP：单对象 SNR 约 55 dB；真实音乐在 12–18 kHz 还有残差，原因未裁决。
- 同配置的 Dolby 码流可以逐字段用作结构参照。

本决定只确定路线和头两个子集，供评审。独立性规则不变：DRP 仍是必需参考；MacinDecode 只用于交叉对照，
它的结果不作为本项目的阶段条件（AGENTS.md、ADR-0001 第 6 条）。

## 依据

### 规范

1. **TOC。** `b_static_dmx = 0` 时，TOC 写 `n_fullband_dmx_signals_minus1` 和核心一侧的 `bed_dyn_obj_assignment()`
   （`TS103190-2:v1.3.1:6.2.1.9`、`TS103190-2:v1.3.1:6.2.1.10`）。
2. **`audio_data_ajoc`。** 核心改用 `var_channel_element()`，其后依次是核心的 `b_dmx_timing`、`oamd_timing_data()`、
   `oamd_dyndata_single()` 和 `b_oamd_extension_present`。再往后是与 M3 相同的 `ajoc()`、`ajoc_dmx_de_data()` 和完整模式的 OAMD
   （`TS103190-2:v1.3.1:6.2.3.4`）。解码器用第一份 OAMD 做核心解码，用第二份做完整解码（`TS103190-2:v1.3.1:4.8.3.4.2`）。
   `oamd_dyndata_single()` 只为动态对象写位置，LFE 等非动态对象走另一分支（`TS103190-2:v1.3.1:6.2.8.3`）。
3. **`var_channel_element()`。**（`TS103190-2:v1.3.1:6.2.4.4`）
   - 先写 `var_codec_mode`。取 A-SPX 时，I 帧写 `aspx_config()`；信号数不超过 5 时，再写 `companding_control()`。
   - 5 路且无 LFE 时，依次写 `two_channel_data()`、`var_coding_config`、`two_channel_data()` 和 `mono_data(0)`；
     `var_coding_config` 取 1 时，后两项换成 `three_channel_data()`。
   - 取 A-SPX 时，最后再写两个 `aspx_data_2ch()` 和一个 `aspx_data_1ch()`。
   - 伪代码 14a 把末尾三路排到 A-JOC 输入的最前面（`TS103190-2:v1.3.1:5.7.2.1`）：
     编码顺序 `[a, b]`、`[c, d]`、`e` 对应 `Qin_AJOC = [c, d, e, a, b]`。
4. **dac4。** 动态核心不是声道布局。表 71 和伪代码 26 对它给出 `pres_ch_mode_core = −1`（`TS103190-2:v1.3.1:6.3.3.1.28`），
   因此 `ac4_presentation_v1_dsi` 写 `b_presentation_core_differs = 1`、`b_presentation_core_channel_coded = 0`（`TS103190-2:v1.3.1:E.10`）。
   子流 DSI 写 `b_static_dmx = 0` 和 `n_dmx_objects_minus1`（`TS103190-2:v1.3.1:E.11`）。
5. **OAMD 的位置。** A-JOC 的 OAMD 公共数据和定时数据既可以放在 OAMD 子流，也可以分别放在 `ac4_substream_info_ajoc` 和
   `audio_data_ajoc`（表 7，`TS103190-2:v1.3.1:4.8.3.4.2`）。M3 的放法仍然合法。
6. **`md_compat`。** `md_compat = 1` 允许最多 6 路对象轨道和 15.1 个 A-JOC 重建对象（表 55，`TS103190-2:v1.3.1:6.3.2.2.3`）。
   5 路核心加至多 15 个对象仍可用 1；7 路和 9 路核心分别需要 2 和 3。
   20.1 个对象超出 0–3 各档的上限，本版规范下只能写 7，即不限。
7. **A-SPX 的频带。**
   - 主表由 `aspx_master_freq_scale`、`aspx_start_freq` 和 `aspx_stop_freq` 从模板表中截取
     （表 190、表 191，伪代码 67，`TS103190-1:v1.4.1:5.7.6.3.1.1`）。
   - 交叉子带 `sbx` 再由 3 位的 `aspx_xover_subband_offset` 在主表内上移（伪代码 68，`TS103190-1:v1.4.1:5.7.6.3.1.2`）。
   - 取高分辨率模板、`aspx_start_freq = 7`、`aspx_stop_freq = 0` 时，主表覆盖子带 40–62，共 8 组。
     偏移取 7 得到 `sbx = 59`，A-SPX 只覆盖子带 59–61，约 22.1–23.25 kHz。
8. **A-SPX 的量化与码本。** 包络反量化为 `64 × 2^(qscf / a)`，噪声为 `2^(6 − qscf_noise)`
   （伪代码 82、83，`TS103190-1:v1.4.1:5.7.6.3.5`）。两者都用 Huffman 差分编码。
   码本只在 Part 1 随附的 `ts_103190_tables.c` 中，`tools/gen_spec_tables.py` 已读取这份文件生成 ASF 码本。
9. **A-SPX 的延迟。**
   - 长帧时，A-SPX 的 HF 生成器延迟 `ts_offset_hfgen = 6` 个时隙，即 384 个采样（表 192，`TS103190-1:v1.4.1:5.7.6.3.2`）。
   - 此外还有 5.7.1 的全局 6 时隙历史，以及表 188 的 `d_pcm = 352`（`TS103190-1:v1.4.1:5.6.2`）。
   - M3 的参数窗起点 `−736 = −352 − 6 × 64`，是在 SIMPLE 路径上用 DRP 标定的。

### Dolby 码流的实测（MacinDecode 记录，提交 `15f2975`）

- **对象分配。** 核心与完整模式的 `bed_dyn_obj_assignment()` 都是 `b_dyn_objects_only = 1`。有 LFE 时对象 0 为 LFE，
  其余为连续编号的动态对象。
- **核心网格。** 核心对象的位置在全时长内不变，按核心宽度取固定模板。
  - 5 点模板为 `(0, 0, 0)`、`(62, 0, 0)`、`(31, 0, 0)`、`(0, 62, 0)`、`(62, 62, 0)`，即前方 L、R、C 和房间的两个后角
    （`macindecode-ac4-metadata` 中的 `GRID_5`）。
  - 7、9、11 点模板在此基础上增加高度点或侧后点。
  - 源 bed 和创作对象都折入这些固定对象，侧环绕与后环绕同落后方一对；完整模式保留对象的身份与运动。
- **交叉子带。** 768 kbps 的 `sbx` 为 36（13.5 kHz），1500 kbps 为 50；另有一份 128 kbps 样本为 34。
- **其他差异。** 已核对的样本另带一条 OAMD 子流，`dac4` 的 codec string 为 `ac-4.02.01.04`；
  其中的 `md_compat = 4` 在 v1.3.1 中是保留值。

## 决策

1. **路线。** 后续子集向主流配置靠拢。M3 的静态路径保留为已验证的基线。ADR-0008 后续扩展中列出的
   去相关器、LFE、位置渐变和码率优化，不再在静态路径上做，改在本路线上实现。

2. **M4-1：5 点固定网格的动态下混，仍用 SIMPLE。**
   - **TOC。**
     - `b_static_dmx = 0`，`n_fullband_dmx_signals_minus1 = 4`。
     - 核心和完整模式的 `bed_dyn_obj_assignment()` 都写 `b_dyn_objects_only = 1`。
     - `b_lfe = 0`，LFE 留到第 4 条。对象数仍为 1–15，`md_compat = 1`。
   - **核心对象。**
     - 5 个动态对象依次放在 `GRID_5` 的五个点上，位置和增益全程不变。
     - 下混增益不改，仍按 ADR-0008 第 5 条用表 A.3 计算五路声像。侧后与后方的对象因此只落到后方一对，与 Dolby 的折叠方式一致。
     - 在 5.1 输出上，两个后角点与表 A.3 的 Ls、Rs 渲染结果相同。
   - **`var_channel_element()`。**
     - `var_codec_mode = SIMPLE`。
     - 按伪代码 14a，第一个 `two_channel_data()` 载后方一对；`var_coding_config = 0` 之后，第二个载 L、R，`mono_data(0)` 载 C。
       这样 `Qin_AJOC` 仍按 L、R、C、后左、后右排列，dry 矩阵的列序与 M3 相同。
     - 复用 5.X 声道元素已有的 `two_channel_data()` 和 `mono_data()` 写法。
     - 核心 OAMD 的对象按 `Qin_AJOC` 的顺序对应。这是 MacinDecode 对 Dolby 码流的读法，待 DRP 的核心解码确认。
   - **`audio_data_ajoc`。**
     - `b_some_signals_inactive = 0`，写 `b_dmx_timing = 1` 和核心的 `oamd_timing_data()`。
     - 核心的 `oamd_dyndata_single()` 写 5 个对象的绝对位置，`b_oamd_extension_present = 0`，其后与 M3 相同。
     - 核心对象暂按 `12f42de` 的做法逐块关闭 trim，读回 Dolby 码流后再确认（见未决问题）。
   - **dac4。** `b_presentation_core_channel_coded = 0`；子流 DSI 写 `b_static_dmx = 0`、`n_dmx_objects_minus1 = 4`。
   - **验收。**
     - MacinDecode 拒绝 SIMPLE，所以本子集的音频仍由 DRP 和 ICLForge 验收。
     - 同一输入下，核心五路的谱和 dry 参数都与 M3 相同，DRP 的完整解码预期与 M3 逐采样一致；不一致时先查时间轴。
     - 核心对象关闭 trim 时，5.1 核心解码也应与 M3 相同。
     - 结构层用 MacinDecode 读回本子集和 Dolby 256 kbps 码流，逐字段对照拓扑、对象分配和核心 OAMD 位置。
       核心 OAMD 位于 `var_channel_element()` 之后，它对 SIMPLE 元素的语法解析能走多远需要实测；这一项只作交叉对照。

3. **M4-2：最小 A-SPX。** 在 M4-1 的基础上改为 `var_codec_mode = ASPX`。
   - **配置。**
     - `aspx_config()` 取高分辨率模板、`aspx_start_freq = 7`、`aspx_stop_freq = 0`，`aspx_xover_subband_offset = 7`，即 `sbx = 59`。
     - 包络用 FIXFIX 单包络，不用正弦添加、TNA 和 FIC/TIC 交织，`companding_control()` 全部关闭。
     - 核心 ASF 只编码 `sbx` 以下的频带。
   - **包络与噪声。** 由输入在 A-SPX 范围内的 QMF 能量估计并量化，不写固定值；AGENTS.md 不允许只返回缺省值的占位实现。
     一般内容在 22 kHz 以上能量很低，结果多落在下限；放进这个频段的测试音，按包络的量化步长核对。
   - **码本。** 扩展 `tools/gen_spec_tables.py`，从 Part 1 随附文件生成 A-SPX 码本，沿用现有的码表核对方法。
   - **时间。** A-SPX 路径比 SIMPLE 多 384 个采样（表 192）。核心延迟 D 和参数窗起点要据此重新推导，
     并像 ADR-0008 那样先用 DRP 脉冲标定，标定后才拿去对照其他解码器。
   - **验收。**
     - `sbx` 以下沿用 M1、M3 的波形判据；DRP 须能无错解码。
     - 本子集满足 MacinDecode 支持矩阵的条件：动态核心、长帧 A-SPX、压扩关闭、无交织、无活动 DE，预期它从这里起可以解码。
     - 按此前确定的条件把 MacinDecode 用作校准过的交叉对照：在已有独立结论的输入上复现结果、相关判读先经裁决、固定版本。

4. **之后的工作（本决定不展开）。**
   - 真正的 A-SPX 包络估计，以及更低的交叉频率（Dolby 768 kbps 为 13.5 kHz）。验收方法要从波形改为能量与包络。
   - LFE：先定 ADR-0005 边界帧的验收口径；LFE 对象走 `object_info_block()` 的非动态分支。
   - 7 点、9 点网格，以及相应的 `md_compat`。
   - OAMD 子流和去相关器。

## 后果

- 输出可以与 Dolby 同配置的码流逐字段对照；从 M4-2 起，还能用 MacinDecode 做交叉解码。
- M4-1 的改动集中在 TOC、`audio_data_ajoc`、dac4 和声道元素的写法。下混、QMF、dry 估计、OAMD 和封装都沿用 M3。
- M4-2 要引入 A-SPX 的配置、包络估计、码本和新的延迟标定，是本路线上第一处成本较高的工作。
- 最小 A-SPX 不节省码率。它在 22 kHz 以上的重建只用来验证语法和时间，不代表 A-SPX 的感知质量。
- 在 7.1 及以上的输出上，核心解码会把侧后内容放到后角。这与 Dolby 的折叠一致，但与 M3 的静态 bed 不同。

## 未决问题

- **核心对象的 trim。** Dolby 码流的核心 OAMD 是否关闭 trim，读回后再定。若不关闭，缺省 trim 会衰减两个后角点。
- **A-SPX 路径的延迟。** 表 192 的 384 个采样如何与 5.7.1 的全局 6 时隙叠加，以 DRP 标定为准。
  MacinDecode 也把 LFE 相对 A-SPX 通路的延迟列为判读。
- **18 kHz 以上的参照。** MacinDecode 不把 DRP 在 18 kHz 以上的输出当作规范目标，M4-2 的 A-SPX 频段需要另找能量依据。
- **ICLForge 的支持范围。** 它能否解动态下混和 A-SPX，需要实测。
- **`md_compat = 4`。** Dolby 的 20.1 码流写的是 4，它在 v1.3.1 中是保留值；本版规范下 20.1 只能写 7（不限），
  两者对解码器选择 presentation 的含义不同。目标预算中的 L4 20+1 采用哪个值，待定。
