# ADR-0004：直接编码对象子集 M2

- 状态：Proposed
- 日期：2026-11-27

## 背景

[ADR-0003](0003-minimal-encoding-subset.md) 第 1 条把 M2 定为直接编码对象加 OAMD：子流组 `b_channel_coded = 0`、
`b_ajoc = 0`，对象由 `ac4_substream_info_obj` 描述，承接 [ADR-0002](0002-input-timeline-and-capability-profile.md)
的时间线、共享定时、空间映射和对象增益用例。M2 只作元数据链路的验证配置，不直接对应 L3/L4 预算。

ADR-0003 的「进入 M2 的条件」有三项：

- M1 四层验收全部通过并留有记录。音频层已按块自适应判定通过。结构层还缺三项记录：解码器实际处理的帧数、
  同步帧 CRC 错误数，以及识别到的码流版本 2。这三项补齐后，M1 才满足这一条件。
- 读完 OAMD 相关条款，确定控制数据延迟对 OAMD 时序的影响。结论见第 6、7 条。
- 含对象 presentation 的 track 数受 `md_compat` 限制。M2 只有 1 或 2 个 track，取值见第 2 条。

M2 沿用 M1 的帧结构、presentation 子流和单声道 ASF 路径，不同之处在子流组、OAMD 子流、presentation 子流的对象分支和
`dac4`。规范基线同 ADR-0003 的 [spec/MANIFEST.json](../../spec/MANIFEST.json)，过渡语义按其中 TS 103 448 V1.1.1 的
渲染器条款核对。

## 决策

1. **范围。**
   - 一个 presentation、一个子流组。组内 1 或 2 个音频子流，每个子流载 1 个动态对象，不含 LFE、bed 对象和 ISF 对象
     （`TS103190-2:v1.3.1:6.2.1.11`）。
   - 先做单对象。双对象用来验证一份定时数据同时管两个对象。两个对象各占一个单声道子流，沿用 M1 的编码路径，
     不引入声道对元素。
   - 不用 A-JOC、替代 presentation（`b_alternative = 0`）和 OAMD 扩展。对象属性只用位置和增益，见第 5 条。

2. **TOC 与 presentation。** 沿用 ADR-0003 第 2、3 条，以下不同：
   - `md_compat = 1`。含对象的 presentation 不能取 0；取 1 时最多 6 个 track（表 55，`TS103190-2:v1.3.1:6.3.2.2.3`）。
   - `ac4_substream_group_info`（`TS103190-2:v1.3.1:6.2.1.6`）：
     - `b_substreams_present = 1`、`b_hsf_ext = 0`、`b_content_type = 0`。
     - 单对象写 `b_single_substream = 1`；双对象写 0，并写 `n_lf_substreams_minus2 = 0`。
     - `b_channel_coded = 0`，随后写 `b_oamd_substream = 1` 和 `oamd_substream_info`。每个子流写 `b_ajoc = 0` 和
       `ac4_substream_info_obj`。这一分支不写 `sus_ver`，由 `ac4_substream_info_obj` 末尾置 1。
   - `oamd_substream_info`（`TS103190-2:v1.3.1:6.2.1.13`）：`b_oamd_ndot = 1`，`substream_index` 指向 OAMD 子流。
   - `ac4_substream_info_obj`：`n_objects_code = 1`、`b_dynamic_objects = 1`、`b_lfe = 0`、`b_sf_multiplier = 0`、
     `b_bitrate_info = 0`、`b_audio_ndot = 1`。
   - `substream_index_table`：单对象 `n_substreams = 3`，双对象为 4，依次为音频子流、OAMD 子流和 presentation 子流。
     顺序属于工程选择。
   - 6.2.1.11 的语法把 `n_objects_code = 5` 解为 7 个对象，并把 LFE 计入 `num_objects`。表 60
     （`TS103190-2:v1.3.1:6.3.2.10.2`）则把 5–7 列为保留，对象数写作"码值对应数加 `b_lfe`"。
     M2 只用码值 1 且不带 LFE，两种读法在这里一致。

3. **对象本体。**
   - `ac4_substream` 在 `b_channel_coded = 0`、`b_ajoc = 0` 时进入 `audio_data_objs`。单个对象经 `objs_to_channel_mode`
     取单声道，再进入 `audio_data_chan(mono)`（`TS103190-2:v1.3.1:6.2.2.2`、`TS103190-2:v1.3.1:6.2.3.2`、
     `TS103190-2:v1.3.1:6.2.3.3`）。`b_alternative = 0` 时 `metadata()` 不含对象字段（`TS103190-2:v1.3.1:6.2.7.1`）。
   - 因此音频子流沿用 ADR-0003 第 4 条的全部取值。同一 PCM 和量化下，它应与 M1 的音频子流逐字节相同，实现时用测试锁定。
   - 量化采用 M1 的验收配置，即块自适应，上限 160 和 136。

4. **OAMD 子流。** OAMD 的公共数据、定时数据和动态数据都在 `oamd_substream` 中
   （表 7，`TS103190-2:v1.3.1:4.8.3.4.2`；`TS103190-2:v1.3.1:6.2.2.4`）。
   - 每帧写 `b_oamd_common_data_present = 1`，其中 `b_default_screen_size_ratio = 1`、`b_bed_object_chan_distribute = 0`、
     `b_additional_data = 0`（`TS103190-2:v1.3.1:6.2.8.1`、`TS103190-2:v1.3.1:6.3.9.2`）。
   - 每帧写 `b_oamd_timing_present = 1` 和 `oamd_timing_data`，取值见第 6 条。一份定时数据管组内全部对象
     （`TS103190-2:v1.3.1:6.3.9.3.1`）。
   - 动态数据为 `oamd_dyndata_multi`，对象顺序即本体在音频子流中出现的顺序（`TS103190-2:v1.3.1:6.3.9.5`）。
     `b_oamd_ndot = 1` 作为 I 帧标志传入，每个对象的第 0 块不做差分（`TS103190-2:v1.3.1:6.2.8.4`、`TS103190-2:v1.3.1:6.2.8.5`）。

5. **对象属性子集。** 每个 `object_info_block` 按以下取值：
   - `b_object_not_active = 0`，`b_add_table_data = 0`，不写扩展精度位置、修整和耳机渲染（`TS103190-2:v1.3.1:6.2.8.10`）。
   - 增益（`TS103190-2:v1.3.1:6.3.9.7.2`–`TS103190-2:v1.3.1:6.3.9.7.5`，表 100–102）：
     - 0 dB 用 `b_default_basic_info_md = 1`；
     - +15…+1 dB 和 −1…−49 dB 用 `basic_info_md = 0b0`、`object_gain_code = 0b0` 加 `object_gain_value`；
     - −∞ 用 `basic_info_md = 0b0` 加 `object_gain_code = 0b10`。
     - 优先级取缺省值。
   - 位置每块写绝对坐标（`b_diff_pos_coding = 0`）。X、Y 为 `pos3D / 62`，码值取 0–62；Z 为符号乘 `pos3D_Z / 15`
     （`TS103190-2:v1.3.1:6.3.9.8.4.5`–`TS103190-2:v1.3.1:6.3.9.8.4.8`）。输入坐标按 ADR-0002 第 5 条换算到 AC-4 房间坐标。
   - 区域组和其他属性组都写缺省：`b_grouped_zone_defaults = 1`、`b_grouped_other_defaults = 1`
     （`TS103190-2:v1.3.1:6.3.9.8.5`、`TS103190-2:v1.3.1:6.3.9.8.10`）。
   - 每帧第 1 块起也写全部属性：`b_basic_info_reuse = 0`、`b_render_info_reuse = 0`、`b_render_info_partial_reuse = 0`。
     复用和差分编码留到码率工作。
   - 按 ADR-0002 第 4 条，不在网格上的坐标或增益，非缺省的尺寸、区域、发散、距离和屏幕相关属性，以及非零 diffuse，
     都在编码前返回结构化错误。`object_basic_info`、`object_render_info` 和 `add_per_object_md` 的字段中没有与 diffuse
     对应的项（`TS103190-2:v1.3.1:6.2.8.6`、`TS103190-2:v1.3.1:6.2.8.7`、`TS103190-2:v1.3.1:6.2.8.10`）。

6. **时间映射。**
   - **更新位置。** 第 k 帧第 b 块在帧内采样 `u_b = sample_offset + 32 × block_offset_factor_b` 生效，`0 ≤ u_b ≤ 2047`，
     一直有效到下一块生效（[TS103190-2:v1.3.1:5.9.2](https://www.etsi.org/deliver/etsi_ts/103100_103199/10319002/01.03.01_60/ts_10319002v010301p.pdf#page=98)）。
     每帧最多 7 块，`sample_offset` 为全帧共用的 0–31（`TS103190-2:v1.3.1:6.2.8.2`、`TS103190-2:v1.3.1:6.3.9.3`）。
   - **跨对象共享。** 定时数据只有一份，组内每个对象在每个块位置都有一块，`ramp_duration` 也按块共用
     （`TS103190-2:v1.3.1:6.2.8.4`）。没有事件的对象要在该位置重发当前状态。对象静止时，任意过渡时长都不改变轨迹；
     对象正在过渡时，块的过渡时长须等于它剩余的过渡时长。两个对象在同一块要求不同时长时，按 ADR-0002 第 4 条拒绝。
   - **事件到块。** TS 103 448 的伪代码 19 在生效采样当场就走第一步渐变；过渡时长为 R 时，在生效后第 R 个采样到达目标
     （[TS103448:v1.1.1:5.5](https://www.etsi.org/deliver/etsi_ts/103400_103499/103448/01.01.01_60/ts_103448v010101p.pdf#page=32)）。
     按 ADR-0002 第 5 条的事件模型：
     - 在 `t` 跳变（时长 0）：块在 `t` 生效，`ramp_duration = 0`。
     - 从 `t` 起、时长 `d > 0` 的过渡：块在 `t + 1` 生效，`ramp_duration = d − 1`。可直接表示的时长为 1–2048。
     - 按伪代码 19 逐采样模拟，`t = 0`、`d = 4`、从 0 到 1 的过渡在采样 0、2、4 取 0、0.5、1，与 ADR-0002 的用例一致；
       直接在 `t` 生效、取 `ramp_duration = d` 时为 0.2、0.6、1。
     - 纯跳变序列的网格偏移不变，纯过渡序列的偏移整体加 1。ADR-0002「上游分块」用例中，若每 480 个采样的更新是过渡，
       通过的网格偏移是 1 而不是 0。
     - 生效采样落到下一帧时，事件写入下一帧。
   - **I 帧重发。** ADR-0003 第 2 条使每帧都是 I 帧，因此每帧至少一块（`TS103190-2:v1.3.1:6.3.9.3.6`）。
     第 0 块放在 `u = sample_offset`，写各对象的当前状态；
     跨帧未完成的过渡以同一目标、剩余时长重发，逐采样模拟的轨迹与不打断时相同。这一块占每帧 7 块中的 1 块，属于工程选择。
   - **过渡时长的编码。** 依次优先用时长码（0、512、1536）、表 95 和 11 位显式值（表 94、95）。
     6.3.9.3.8 和 TS 103 448 表 2 给出的范围是 [0, 2047]，表 95 的第 15 项却是 2048，M2 不用这一项。
   - **帧原点。** 5.9.2 的偏移从"当前编码帧的第一个 PCM 采样"起算，但条文和图 10 都没有给出它在编码器输入时间线上的位置。
     记第 k 帧原点为输入采样 `k × 2048 + Δ`。M2 的实现先取 `Δ = 0`，即第 k 帧对应输入 `[k × 2048, (k + 1) × 2048)`。
     时间验收实测后写定 `Δ`，并像 `D` 一样随编码结果报告。元数据按 ADR-0002 第 6 条一次给出，任何 `Δ` 都不需要额外前视。

7. **控制数据延迟。**
   - 23.4375 fps 时，帧对齐延迟 `d_pcm = 352` 个采样，控制数据延迟 `d_ctrl = 1` 帧（表 188，`TS103190-1:v1.4.1:5.6.2`）。
     QMF 域工具的控制数据与同一 raw 帧的谱数据对齐，由解码器暂存后施加（`TS103190-1:v1.4.1:5.7.2`）。
     Part 2 要求解码器把对象属性同步到对象本体的 PCM 采样，并说明二者在解码后同步
     （`TS103190-2:v1.3.1:5.9.2`、`TS103190-2:v1.3.1:F.1`）。
   - 因此编码器不为控制数据延迟挪动 OAMD。OAMD 与它描述的对象本体写在同一帧，帧内偏移按第 6 条计算；
     帧对齐和控制 FIFO 由解码器负责。
   - 这一结论只确定 OAMD 写在哪一帧，不确定第 6 条的 `Δ`。`Δ` 可能与 `d_pcm`、QMF 路径（577 + 384 个采样）等延迟分量有关，
     须由独立解码和渲染实测。

8. **presentation 子流与封装。**
   - presentation 子流（`TS103190-2:v1.3.1:6.2.2.3`）沿用 ADR-0003 第 5 条。对象 presentation 的 `pres_ch_mode` 和
     `pres_ch_mode_core` 都是 −1（伪代码 25、26，`TS103190-2:v1.3.1:6.3.3.1.27`、`TS103190-2:v1.3.1:6.3.3.1.28`）：
     - `custom_dmx_data` 不写入任何位（`TS103190-2:v1.3.1:6.2.9.2`）；
     - `loud_corr` 写一位 `b_obj_loud_corr = 0`，其后各项都不出现（`TS103190-2:v1.3.1:6.2.9.1`）；
     - `b_additional_data = 0`，所以不写 `b_oamd_common_timing`（`TS103190-2:v1.3.1:6.3.3.1.17b`）。
   - 同步帧沿用 ADR-0003 第 8 条，媒体类型写 `audio/ac4; version=02.01.01`。
   - MP4 沿用 ADR-0003 第 8 条，`dac4` 中以下不同（`TS103190-2:v1.3.1:E.10`、`TS103190-2:v1.3.1:E.11`）：
     - `md_compat = 1`；`b_presentation_channel_coded = 0`，不写声道模式和声道组；MIME codecs 写 `ac-4.02.01.01`
       （`TS103190-2:v1.3.1:E.13`）。
     - `b_presentation_core_differs = 1`、`b_presentation_core_channel_coded = 0`。E.10.2 按字面在 `pres_ch_mode_core` 为 −1
       时要求 true，与 M1 是同一个待核对项。
     - `ac4_substream_group_dsi`：`b_channel_coded = 0`；`n_substreams` 等于音频子流数（E.11.2）；每个子流写
       `dsi_sf_multiplier = 0`、`b_substream_bitrate_indicator = 0`、`b_ajoc = 0`、`b_substream_contains_dynamic_objects = 1`，
       bed、ISF 两个标志和保留位为 0。
     - `AC4SampleEntry` 的 `channelcount` 按表 E.3 应写首个 presentation 的输出声道数，解码器忽略该字段。
       对象 presentation 的输出声道数取决于渲染布局，M2 的取值待核对。
   - 对象本体与 M1 走同一路径，预期输入采样 `t` 仍在 DRP 未裁剪输出的 `t + 3392` 处（ADR-0003 第 9 条），由时间验收确认。

## 后续验收

M2 沿用 ADR-0003 第 12 条的四层验收，以下为新增或改动：

- **结构**：
  - 独立解析器分别读取两种封装，核对处理帧数、逐帧解析错误、同步帧 CRC 错误、码流版本 2、一个 presentation、
    `b_channel_coded = 0` 的子流组、对象数和 OAMD 子流。
  - 用独立 MP4 解析器读取 `dac4`，与 TOC 对照 `md_compat = 1`、`b_presentation_channel_coded = 0` 和子流组成标志。
    只把 `md_compat` 改为 0 时，字段检查必须失败。
  - 单对象码流的音频子流与同一输入的 M1 音频子流逐字节相同。
- **时间**：
  - 本体：沿用 M1 的 2049 采样脉冲用例，以单对象固定位置渲染，确认本体延迟。
  - 帧原点：本体取稳态信号，位置在左前 `(0, 0, 0)` 与右前 `(1, 0, 0)` 之间跳变（时长 0）。跳变分别放在帧首、帧中和帧内
    最后一个网格点，`sample_offset` 取 0 和一个非零值，两种封装各测一遍。按预定采样坐标测各声道能量切换的位置，求出 `Δ`，
    并确认它不随位置、帧号和封装变化。参考渲染器可能按 32 个采样的块取元数据，判据按块粒度设容差。
  - 过渡：同一对象做时长 512 和一个非网格时长的增益过渡，核对起点和 `t + d` 处的电平，区分第 6 条的 `t + 1` 映射与
    直接映射。另做跨帧过渡，确认 I 帧重发处没有折点。
- **空间与增益**：按 ADR-0002 的「空间映射」和「对象增益」用例验收，误差容限在实现前写定。
- **音频**：对象固定在单个扬声器位置时，该声道应按已知增益和延迟复现本体。门限沿用 M1 块自适应配置的 SNR 与频带口径，
  渲染增益另行实测。
- **确定性**：Linux x86_64 与 macOS arm64 的两种封装逐字节相同，以码流哈希回归。
- **独立解码器**：预期 DRP 能解码并渲染直接编码对象，M2 的第一个码流先确认这一点。Librempeg 是否支持直接编码对象和
  OAMD 待核对；不支持时，第二个独立参考另行决定。

## 未决问题

- 第 6 条的帧原点 `Δ`。
- `b_presentation_core_differs` 的取值，同 ADR-0003 第 8 条。
- 对象 presentation 的 `channelcount`。
- 6.2.1.11 与表 60 在 `n_objects_code = 5` 和 LFE 计数上的分歧。支持 LFE 或 7 个对象前须核对。
- 表 95 的 2048 与过渡时长范围 [0, 2047] 的冲突。
- DRP 以外能独立渲染直接编码对象的参考。
- ADR-0002 的未决项中，bed 的表示、尺寸精度和经参考渲染验证的过渡形式仍未决。diffuse 没有对应字段，M2 按第 5 条拒绝非零值。
