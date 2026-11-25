# ADR-0003：首个编码子集 M1

- 状态：Proposed
- 日期：2026-11-25

## 背景

README 推进顺序的第 1 步，是明确最小编码子集、输入契约和独立参考验收方法。
[ADR-0002](0002-input-timeline-and-capability-profile.md) 的后续验收也要求：定义最小子集时，一并交付帧映射规则、
标明依据的能力描述和验收用例。

本决定定义首个验收子集 M1，并给出后两个阶段的目标和进入条件。M1 只做声道式单声道，先用独立解码器验收码流结构、
时间对齐和 ASF 核心编码；对象元数据和 A-JOC 在此基础上逐步加入。M1 的规范基线见
[spec/MANIFEST.json](../../spec/MANIFEST.json)。

## 决策

1. **分三个阶段，每个阶段单独验收。**
   - M1：声道式单声道，即本决定。
   - M2：直接编码对象加 OAMD。子流组 `b_channel_coded = 0`、`b_ajoc = 0`，对象由 `ac4_substream_info_obj` 描述
     （`TS103190-2:v1.3.1:6.2.1.11`）。承接 ADR-0002 的时间线、共享定时、空间映射和对象增益用例。
   - M3：受限 A-JOC，先用静态下混（`b_static_dmx = 1`，`TS103190-2:v1.3.1:6.2.1.9`）。

   上一阶段通过独立验收后才进入下一阶段。M2、M3 的码流配置在各自的决定中写定。

2. **帧与 TOC。** 语法见 `TS103190-2:v1.3.1:6.2.1.1`。
   - 48 kHz、每帧 2048 采样、`frame_rate_index = 13`，沿用 ADR-0002 第 2 条；`fs_index = 1`（`TS103190-1:v1.4.1:4.3.3.2.5`）。
   - `bitstream_version = 2`。这一版码流只能由符合 Part 2 的解码器解码（`TS103190-2:v1.3.1:6.3.2.1.1`）。
     选它是为了让 M2、M3 沿用同一套 TOC 与 presentation 结构，属于工程选择。
   - 每帧都是 I 帧：`b_iframe_global = 1`（`TS103190-2:v1.3.1:6.3.2.1.3`），各子流的 `b_audio_ndot`、`b_pres_ndot` 都为 1。
   - `sequence_counter` 从 0 开始逐帧加 1，到 1020 后回到 1（`TS103190-1:v1.4.1:4.3.3.2.2`）。
     MP4 中第一个 sample 取 0（`TS103190-2:v1.3.1:E.2`）。
   - 单 presentation：`b_single_presentation = 1`。`b_wait_frames`、`b_payload_base`、`b_program_id` 都为 0。

3. **presentation 与子流组。**
   - `ac4_presentation_v1_info`（`TS103190-2:v1.3.1:6.2.1.3`）各字段取值：
     - `b_single_substream_group = 1`；`presentation_version = 1`，写作 `b_tmp` 序列 1、0（`TS103190-1:v1.4.1:4.2.3.3`）。
     - `md_compat = 0`：presentation 不含对象时最多 2 个 track（表 55，`TS103190-2:v1.3.1:6.3.2.2.3`）。
     - `b_presentation_id = 0`，`b_presentation_filter = 0`，`b_pre_virtualized = 0`，`b_add_emdf_substreams = 0`。
     - `frame_rate_multiply_info` 和 `frame_rate_fractions_info` 在 `frame_rate_index = 13` 时不写入任何位
       （`TS103190-1:v1.4.1:4.2.3.4`、`TS103190-2:v1.3.1:6.2.1.4`）。
     - `emdf_info` 写 `emdf_version = 0`（`TS103190-1:v1.4.1:4.3.3.6.1`）。`key_id = 0` 是工程选择，M1 不带 EMDF 载荷子流。
       `emdf_reserved()` 依次写两个 2 位字段 `n_skip_bytes_length_primary = 1`、`n_skip_bytes_length_secondary = 0`，
       随后写一个保留字节 `0x00`（`TS103190-1:v1.4.1:4.2.14.15`、`TS103190-1:v1.4.1:4.3.15.3`）。
       表 80 的语法框将该结构标作 `emdf_protection()`。现版允许 primary 取 0，旧版将该值列为保留值。
       M1 选择 1 以兼容下文实测的参考播放器。
       [Part 1 V1.3.1 表 175](https://www.etsi.org/deliver/etsi_ts/103100_103199/10319001/01.03.01_60/ts_10319001v010301p.pdf#page=127)
     - `ac4_sgi_specifier` 写 `group_index = 0`。
   - 每个 presentation 都带 `ac4_presentation_substream_info`（`TS103190-2:v1.3.1:6.2.1.12`）：`b_alternative = 0`、
     `b_pres_ndot = 1`、`substream_index = 1`。
   - `ac4_substream_group_info`（`TS103190-2:v1.3.1:6.2.1.6`）：`b_substreams_present = 1`、`b_hsf_ext = 0`、
     `b_single_substream = 1`、`b_channel_coded = 1`、`b_content_type = 0`；`bitstream_version = 2` 时 `sus_ver = 1`。
   - `ac4_substream_info_chan`（`TS103190-2:v1.3.1:6.2.1.8`）：`channel_mode = 0b0`（单声道，表 56）、
     `b_sf_multiplier = 0`、`b_bitrate_info = 0`、`b_audio_ndot = 1`（`frame_rate_factor = 1`）、`substream_index = 0`。
   - `substream_index_table`（`TS103190-1:v1.4.1:4.2.3.11`）：
     - `n_substreams = 2`。此时 `b_size_present` 由语法推定为 1，占 0 位，随后依次写两个子流的大小。
     - `substream_size` 以字节计，超出 10 位时用 `b_more_bits` 和 `variable_bits` 扩展（`TS103190-1:v1.4.1:4.3.3.12.4`）。
     - 子流 0 是音频子流，子流 1 是 presentation 子流。这个顺序是工程选择。

4. **音频子流。**
   - 层级：`ac4_substream`（`TS103190-2:v1.3.1:6.2.2.2`）→ `audio_data_chan(mono)` →
     `single_channel_element`（`TS103190-1:v1.4.1:4.2.6.1`）。
     - `mono_codec_mode = 0`（SIMPLE，`TS103190-1:v1.4.1:4.3.5.1`）；`mono_data(0)` 中 `spec_frontend = 0`（ASF，`TS103190-1:v1.4.1:4.3.5.2`）。
   - `asf_transform_info`：`b_long_frame = 1`，整帧一个 2048 点变换（表 99，`TS103190-1:v1.4.1:4.3.6.1.1`），不做块切换。
     KBD 窗的 α 为 3（表 186，`TS103190-1:v1.4.1:5.5.3`）。
   - `asf_psy_info`：`max_sfb[0]` 占 6 位（表 106），取值不超过 63（表 B.1）；`n_grp_bits = 0`（`TS103190-1:v1.4.1:4.3.6.2.4`）。
   - `asf_section_data`：长帧的分段长度增量占 5 位（`TS103190-1:v1.4.1:4.2.8.3`），码本号 0–11。
   - `asf_spectral_data`、`asf_scalefac_data` 按 `TS103190-1:v1.4.1:4.2.8.4`、`TS103190-1:v1.4.1:4.2.8.5` 和
     `TS103190-1:v1.4.1:5.1.2`、`TS103190-1:v1.4.1:5.1.3`。
     - 量化值的绝对值不超过 8191（`TS103190-1:v1.4.1:5.1.3.1`），比例因子在 0–255 内（`TS103190-1:v1.4.1:5.1.3.2`）。
   - 关闭 SNF：`b_snf_data_exists = 0`（`TS103190-1:v1.4.1:4.2.8.6`、`TS103190-1:v1.4.1:5.1.4.2`）。
   - `metadata`（`TS103190-2:v1.3.1:6.2.7.1`）：
     - `basic_metadata`：`b_more_basic_metadata = 0`。
     - `extended_metadata`：`b_dialog = 0`、`b_channels_classifier = 0`、`b_event_probability = 0`。
     - `sus_ver = 1` 时这里不含 `drc_frame`。
     - `dialog_enhancement` 只写 `b_de_data_present = 0`。`tools_metadata_size` 是 DRC 与 DE 元数据的位数
       （`TS103190-1:v1.4.1:4.3.12.1.1`），M1 中为 1。
     - `b_emdf_payloads_substream = 0`。
   - `audio_size` 以字节计，包括 `audio_data` 及其后的 `fill_bits` 和对齐位（`TS103190-1:v1.4.1:4.3.4.1`）。

5. **presentation 子流。** 语法见 `TS103190-2:v1.3.1:6.2.2.3`。
   - `b_additional_data = 0`，`b_further_loudness_info = 0`。
   - `dialnorm_bits` 固定为 124，即 −31 dBFS（每档 ¼ dB，`TS103190-1:v1.4.1:4.3.12.2.1`）。取值属于工程选择。
   - `drc_frame` 只写 `b_drc_present = 0`（`TS103190-1:v1.4.1:4.2.14.5`），所以 `drc_metadata_size` 为 1
     （`TS103190-2:v1.3.1:6.3.3.1.19`）。
   - `n_substream_groups = 1`，不写组增益；`b_associated = 0`。
   - 单声道时 `pres_ch_mode = 0`、`pres_ch_mode_core = −1`（`TS103190-2:v1.3.1:6.3.3.1.27`、`TS103190-2:v1.3.1:6.3.3.1.28`）。
     这时 `custom_dmx_data` 和 `loud_corr` 不写入任何位（`TS103190-2:v1.3.1:6.2.9.1`、`TS103190-2:v1.3.1:6.2.9.2`）。
   - dialnorm 会影响解码器的响度处理。验收记录要写明解码器的输出参考电平和 DRC 设置，按已知增益比较。

6. **工具范围。** M1 只用 ASF 的长帧路径。以下一律不用：
   - SSF、A-SPX、A-CPL；
   - SAP 与 MDCT 立体声处理、块切换、SNF；
   - DE、DRC 增益、EMDF 载荷、HSF 扩展；
   - 多 presentation、替代 presentation、program ID；
   - `wait_frames` 与平均码率信令。

   这些工具均在 M1 的可配置范围之外。只写当前语法分支实际传输的字段。例如 `asf_snf_data()` 写一位 `b_snf_data_exists = 0`。
   `single_channel_element()` 写入 `mono_codec_mode = SIMPLE` 后进入 `mono_data(0)`，下一位是 `spec_frontend`。
   立体声处理字段 `b_enable_mdct_stereo_proc` 在这条路径占 0 位（`TS103190-1:v1.4.1:4.2.6.1`、`TS103190-1:v1.4.1:4.2.6.2`）。

7. **码率。**
   - 固定量化，每帧字节数随内容变化。
   - 编码配置给出单帧字节上限。超出时返回结构化错误，不静默改变量化，与 ADR-0002 第 4 条一致。
   - 码率控制放到 M1 验收之后。

8. **两种封装。**
   - **同步帧**（`TS103190-2:v1.3.1:C`，具体格式见 `TS103190-1:v1.4.1:G.3`）：
     - `sync_word = 0xAC41`，带 `crc_word`。CRC 覆盖 `frame_size` 和 `raw_ac4_frame`：
       多项式 x¹⁶ + x¹⁵ + x² + 1，初值 0，不反射，不做末尾异或（`TS103190-1:v1.4.1:G.4.2`）。
     - 帧长不小于 0xFFFF 字节时，先写 0xFFFF，再写 24 位帧长。
     - 媒体类型参数写 `audio/ac4; version=02.01.00`，三段依次是 bitstream_version、presentation_version、md_compat，
       顺序按 `TS103190-1:v1.4.1:G.2` 的示例。
   - **MP4**（ISO BMFF，`TS103190-2:v1.3.1:E`）：
     - 轨道与 sample：
       - 非分片单轨；`mdhd` 的 timescale 为 48000，sample_delta 为 2048（表 E.1）。
       - 每个 sample 是一个 `raw_ac4_frame`，不带同步帧头（`TS103190-2:v1.3.1:E.3`）。
       - 所有 sample 都是同步样本，所以不写 `stss`（`TS103190-2:v1.3.1:E.2`）。
     - `AC4SampleEntry`（`ac-4`）：channelcount = 1，samplesize = 16，samplerate = 48000（表 E.3）。
     - `dac4` 中的 `ac4_dsi_v1`（`TS103190-2:v1.3.1:E.6`）：
       - `ac4_dsi_version = 1`、`bitstream_version = 2`、`fs_index = 1`、`frame_rate_index = 13`、`n_presentations = 1`、
         `b_program_id = 0`。唯一的 presentation 条目在 `pres_bytes` 前写 8 位的 `presentation_version = 1`。
       - `ac4_bitrate_dsi`：`b_wait_frames = 0` 时 `bit_rate_mode = 3`（`TS103190-2:v1.3.1:E.7.1`）；
         `bit_rate = 0` 表示未知，`bit_rate_precision = 0xFFFFFFFF`。按 Annex B 计算码率放到码率控制之后。
     - `ac4_presentation_v1_dsi`（`TS103190-2:v1.3.1:E.10`）：
       - `presentation_config_v1 = 0x1F`、`md_compat = 0`、`b_presentation_id = 0`。
       - `dsi_frame_rate_multiply_info = 0`、`dsi_frame_rate_fractions_info = 0`（表 E.12、表 E.13）。
       - `presentation_emdf_version = 0`、`presentation_key_id = 0`。
       - `b_presentation_channel_coded = 1`、`dsi_presentation_ch_mode = 0`。
       - `presentation_v1_channel_groups` 只置 C（伪代码 E.3），对应 CICP 1（表 G.1）。
       - `b_presentation_bitrate_info = 0`，`b_alternative = 0`。
       - 为兼容 GPAC 26.02，M1 在字节对齐后写出可选尾字节。`de_indicator`、`immersive_audio_indicator`、
         `b_extended_presentation_id` 及保留位均为 0。`pres_bytes` 计入这个字节，按本配置为 14
         （`TS103190-2:v1.3.1:E.10.1`）。
     - `ac4_substream_group_dsi`（`TS103190-2:v1.3.1:E.11`）：`n_substreams = 1`、`dsi_sf_multiplier = 0`
       （`TS103190-1:v1.4.1` 表 E.5d），`dsi_substream_channel_groups` 同样只置 C。
     - MIME codecs 写 `ac-4.02.01.00`（`TS103190-2:v1.3.1:E.13`）。
     - `b_presentation_core_differs` 有歧义。`TS103190-2:v1.3.1:E.10.2` 按字面规定 `pres_ch_mode_core` 为 −1 时写 true，
       单声道正是这种情况，但这与字段含义"允许核心解码或完整解码"相反。M1 暂按字面写 true，
       `b_presentation_core_channel_coded = 0`，列为待核对。
     - 设输入为 `N` 个采样，第 9 条定义的总延迟为 `D` 个采样。M1 选用 48000 的 movie timescale，
       与 media timescale 相同。`elst` 写一条速率为 1 的编辑，`media_time = D`、`segment_duration = N`，
       在播放时呈现媒体时间轴上的 `[D, D + N)`。在普通 MP4 使用编辑列表是工程选择，机制见 `TS103190-2:v1.3.1:H.1.4.2`。
       同步帧的有效区间由编码结果中的 `D` 和 `N` 给出。

9. **编码延迟。**
   - `D` 以 48 kHz 未裁剪的解码 PCM 为基准，输入采样 `t` 对应输出采样 `t + D`。沿采样路径核算首个分析窗的起点、
     MDCT 重叠、解码器帧对齐、QMF 分析和合成滤波，以及送入合成的 QMF 历史。单声道 SIMPLE 同样经过 QMF 分析和合成
     （`TS103190-2:v1.3.1:4.8.3.9`、`TS103190-2:v1.3.1:4.8.7`）。
   - 在 23.4375 fps 下，表 188 给出帧对齐的 PCM 延迟 352 个采样（`TS103190-1:v1.4.1:5.6.2`）。
     QMF 合成使用延后 6 个时隙的数据，48 kHz 下对应 `6 × 64 = 384` 个采样
     （`TS103190-1:v1.4.1:5.7.1`、`TS103190-1:v1.4.1:5.7.3.2`）。按实现的完整路径推导 `D`，再用第 12 条的独立解码验证。
     表 188 的 1 帧用于 QMF 控制数据对齐（`TS103190-1:v1.4.1:5.7.2`）。M2 的对象更新另按 `TS103190-2:v1.3.1:5.9.2` 验证。
   - 首尾分析窗超出输入的部分补零，末尾排空重叠状态，并写足覆盖 `[D, D + N)` 的完整帧。
     编码结果记录首个分析窗相对输入采样 0 的起点、`D`、`N` 和实际写出的帧数。

10. **码表。** 按 AGENTS.md，码表在本地取得 MANIFEST 所列文件后生成，不提交。
    - M1 用到的表：
      - ASF 比例因子码本和 1–11 号频谱码本，来自附件 `ts_103190_tables.c`（表 A.1–A.12）；
      - CB_DIM、UNSIGNED_CB、cb_mod 和 cb_off，见 PDF 正文中的表 A.1–A.15；
      - 48 kHz 下 2048 点变换的比例因子频带偏移，见 PDF 正文中的表 B.4。
    - 生成步骤：
      - 只读取 `spec/` 下 SHA-256 与 MANIFEST 一致的文件，生成结果放在构建目录；
      - 码本、频带偏移这类表格一律当作派生表；
      - 单个字段的取值、位宽这类标量常数直接写在代码里，并注明条款。
    - CI 与本地分工：
      - 依赖码表的代码由 cargo feature 或环境变量开启。
      - CI 不下载规范，只覆盖不依赖码表的部分，例如 bit writer、TOC 与两种封装的语法写出、CRC。
      - 依赖码表的测试在本地运行，验收记录中登记所用的 MANIFEST 版本。
    - MANIFEST 的格式：
      - `schema` 是格式版本；
      - `documents` 中每项包含：
        - `id`，引用格式同 AGENTS.md；
        - `title`；
        - `kind`，取 `pdf` 或 `attachment`；
        - 本地文件名 `file`；
        - `url`、`bytes`、`sha256`。

11. **M1 能力描述**，对应 ADR-0002 第 3 条：

    | 项目 | M1 | 依据 |
    | --- | --- | --- |
    | 采样率与帧长 | 48 kHz、2048 个采样、`frame_rate_index = 13` | ADR-0002 第 2 条 |
    | 信号 | 一路全带单声道，无 LFE | 第 3 条 |
    | 对象、bed、位置、尺寸、diffuse | 不支持 | 留给 M2 |
    | 增益与元数据更新 | 不支持 | 留给 M2 |

    输入是一路 48 kHz 的 f32 PCM，按 ADR-0002 第 6 条流式送入。输入含对象、属性时间线或多于一路信号时，
    在编码前返回结构化错误。

12. **验收。** 分结构、时间、音频、确定性四层，各层分别判定。
    - **结构**：
      - 自有读写器做语法往返，只证明读写一致，不作为正确性依据。
      - 用与本项目没有共同实现来源的解码器分别读取两种封装。核对实际处理帧数等于写入帧数，逐帧解析错误为 0，
        同步帧 CRC 错误为 0，并确认识别到码流版本 2、一个 presentation 和一个音频子流。记录工具名称、版本、来源、设置及这些结果。
      - 用独立的 MP4 解析器读取 `dac4`，并与帧内 TOC 对照。断言 `presentation_version = 1`、`md_compat = 0`，
        presentation 和音频子流的声道掩码均为 `0x000002`（仅 C），与 TOC 的单声道配置相符
        （`TS103190-2:v1.3.1:E.6`、`TS103190-2:v1.3.1:E.10`、`TS103190-2:v1.3.1:E.11`）。
        仅将 `dac4` 中的 `presentation_version` 改为 136 时，字段检查必须失败。
    - **时间**：
      - 取 `N = 2049`，分别在输入采样 0、2047、2048 放置单个正脉冲，每个位置 `t` 独立编码。用编码结果报告的 `D` 检查两个输出。
      - 同步帧解码关闭首端延迟裁剪。未裁剪 PCM 须覆盖 `[D, D + N)`，脉冲峰值位于 `t + D`。
      - MP4 按 `elst` 呈现后须恰有 2049 个采样，脉冲峰值位于 `t`。两种检查均使用预定采样坐标，禁止互相关搜索对齐。
    - **音频**：
      - 测试信号：多个频率和电平的正弦、扫频、粉噪、瞬态和数字静音。
      - 在给定量化设置下，比较解码输出与输入的逐帧 SNR 和频带能量误差。
      - 门限在首次独立解码实测后写入本决定，测试方法先固定下来。
      - 数字静音输入预期解码为数字静音。
      - 具体方法见"M1 音频验收方法"一节。
    - **确定性**：同一输入和配置，在 Linux x86_64 和 macOS arm64 上产出逐字节相同的码流（ADR-0002 第 7 条），
      用码流哈希做回归。

## 静音帧的结构互操作记录

按 M1 字段手工写出 12 帧，`sequence_counter` 从 0 到 11，`max_sfb[0] = 0`，`reference_scale_factor = 100`，
仅在字节对齐时补零。正例同步帧共 336 字节，SHA-256 为 `2df01a8e8aacd41b348fbae9ed12d89370f241184061c228193040f9c9c6e217`。
MP4 复用同一组 raw 帧，按第 8 条写入 `dac4`。Dolby Reference Player 4.3.0.19350 输出 2.0 WAV，
关闭 DAP、DRC、限幅和首端延迟裁剪。用 Bento4 1.6.0.0 的 `mp4dump --verbosity 3` 读取容器，
用 MediaInfoLib 26.01 的 `mediainfo --Details=1` 核对两个声道掩码及帧内 TOC。

| 样本 | 同步帧 | MP4 |
| --- | --- | --- |
| M1 正例，primary 为 1，保留字节为 `0x00` | 逐帧解析错误 0，识别出一个 presentation 和一个音频子流 | 逐帧解析错误 0，读回 presentation 版本 1、`md_compat = 0`、两个声道掩码均为 2 |
| 将 primary 改为 0，省去保留字节并重算长度和 CRC | 12 次帧解析错误，进程退出码仍为 0 | 12 次帧解析错误 |
| 只把正例 `dac4` 中的 presentation 版本改为 136 | 与正例相同 | 播放器逐帧解析错误 0，容器读回 136，按第 12 条判为失败 |
| 省略可选尾字节，`pres_bytes` 从 14 改为 13 | 与正例相同 | GPAC 26.02 的 `MP4Box -diso` 读取正例成功，读取此样本时拒绝 `dac4` |

上述实测覆盖结构互操作。端到端延迟和音频质量须用编码器从 PCM 产生的码流验收。

另用这 12 帧检查编辑边界，取 `D = 1000`、`N = 2049`。分别用本项目和 GPAC 26.02 从同一组帧封装 MP4，
两份文件的 movie 和 media timescale 均为 48000。Bento4 对两份文件均读回 `elst.media_time = 1000`、
`segment_duration = 2049`。沿用上述设置，Dolby Reference Player 对两份文件都导出了每声道 2050 个采样。
第 12 条仍要求呈现 2049 个采样，这一采样的差异留待时间验收定位。
时间验收改用编码器码流和实测延迟 `D = 3392` 后，三个 2049 采样的 MP4 均恰好呈现 2049 个采样，见下一节。
`D = 1000` 时多出 1 个采样的原因仍未定位。

## M1 编码器的电平和时间实测

使用本决定所列 MANIFEST 的 Part 1 V1.4.1 PDF 和附件生成码表。输入均为 48 kHz、16 位小端单声道 WAV，
由 `m1_encode` 按缺省 ASF 比例因子 160 编码。归一化 PCM 在进入 MDCT 前乘以 32768。
这个幅度换算由独立解码的电平校准得出。按 `TS103190-1:v1.4.1:5.1.3.2`，比例因子 160 对应谱增益 32768。

使用 Dolby Reference Player 4.3.0.19350，输出参考电平 −31 dB、音量 1，关闭 DAP、DRC、AC-4 与 OAR 限幅，
关闭 AC-4 与 OAR 的首端延迟裁剪。同步帧与 MP4 分别解码。脉冲及静音测 2.0 的左右声道，正弦另测 5.1 的中置声道。

| 输入 | 未裁剪同步帧 | MP4 编辑后 |
| --- | --- | --- |
| 2049 个采样，分别在 0、2047、2048 放置一个值为 26213 的 i16 脉冲 | 峰值分别在 3392、5439、5440 | 每次均呈现 2049 个采样，峰值分别在 0、2047、2048 |
| 704 或 705 个采样，最后一个采样为 26213 | 分别写出 2 或 3 帧，峰值在 4095 或 4096 | 分别呈现 704 或 705 个采样，峰值均在末采样 |
| 24576 个采样的 1 kHz 正弦，`x[t] = round(16383.5 × sin(2π × 1000 × t / 48000))` | 中置稳态峰值 0.502197，2.0 两声道各 0.355072 | 同左 |
| 24576 个零采样 | 两声道均为数字静音 | 呈现 24576 个采样，两声道均为数字静音 |

时间检查按预定采样坐标比较峰值。正弦稳态取输入时间的 `[8192, 16384)`，输入峰值为 0.5 满幅。
Bento4 1.6.0.0 的 `mp4dump --verbosity 3` 对三个 2049 采样的文件均读回
`elst.media_time = 3392`、`segment_duration = 2049`。编码器按这个实测延迟排空末帧并写入编辑列表。
MDCT 重叠、帧对齐和 QMF 模型合计 3361 个采样。独立输出多出的 31 个采样具体来自哪个环节仍待定位。

上述七组输入在 macOS arm64 和 Linux x86_64 上生成的两种封装逐字节相同。
输入末采样为脉冲的 2049 采样用例纳入 `encoder` 模块的哈希回归。同步帧 SHA-256 为
`7d09e4513b5844089f422e6d8c04c18745a61df863661f29502ec5d8f41bb9fe`，MP4 为
`d633c2ec1560af0982002774e69f1997ec3deb66628539488cf0bb4ff29ca0f1`。完整音质验收仍需第 12 条规定的信号与门限。

## M1 音频验收方法

本节在首次音频实测前固定第 12 条音频层的信号、设置和指标。门限在首次实测后写入。

**信号**由 `m1_signals` 生成，均为 48 kHz 单声道 32 位浮点 WAV，长度为整数帧。生成只用 `libm` 和 IEEE 基本运算，
例程测试固定了各文件的 SHA-256。

| 文件 | 采样数 | 内容 |
| --- | --- | --- |
| `sine_<f>hz_m06dbfs.wav`，f 为 100、997、5000、15000 | 98304 | `A × sin(2π × f × t / 48000)`，`A = 10^(−6/20)` |
| `sine_997hz_m20dbfs.wav`、`sine_997hz_m40dbfs.wav`、`sine_997hz_m60dbfs.wav` | 98304 | 997 Hz，峰值分别为 −20、−40、−60 dBFS |
| `sweep_20hz_20000hz_m06dbfs.wav` | 393216 | 指数扫频，瞬时频率从 20 Hz 升到 20 kHz，峰值 −6 dBFS |
| `pink_noise_rms_m20db.wav` | 196608 | 高斯白噪声经 Paul Kellet 的经验粉噪滤波器，均方根缩放到 0.1 |
| `noise_bursts.wav` | 196608 | 16 个指数衰减的高斯噪声脉冲，起点落在帧内 16 个不同位置 |
| `silence.wav` | 24576 | 数字静音 |

粉噪滤波器在 48 kHz 下，20 Hz 至 20 kHz 内与 −3 dB/倍频程的偏差不超过 0.06 dB。噪声脉冲每 12672 个采样出现一个，
标准差 0.1，包络为 `exp(−n/480)`，持续 4800 个采样。

**编码。** `m1_encode` 用比例因子 160（缺省）和 136 各编码一遍。136 的谱增益是 160 的 1/64，量化噪声低得多，
更容易暴露两个解码器之间的差异。这组信号在比例因子 132 及以上都不超出 8191 的量化范围，136 留有余量。

**解码。** 同步帧和 MP4 共用同一组原始帧，时间层已分别核对两种封装，所以音频层只解码 MP4，按 `elst` 呈现。
Dolby Reference Player 的设置同上一节，输出 5.1，直接读取播放器导出的 RF64 WAV。频谱和 SNR 取中置声道。

**比较。** 运行 `m1_compare INPUT.wav DECODED.wav 0 2`：偏移为 0，声道 2 是 5.1 的中置，预期增益为 1，不做互相关搜索。

- 第 k 帧为输入采样 `[2048k, 2048k + 2048)`。参考 `r` 为输入乘以预期增益，误差为 `y − r`。
  比较器以 f64 读取归一化 PCM，保留 32 位整数的全部有效位。输入及解码窗口内的所有声道均须为有限值。
- 逐帧 SNR 为 `10 log10(Σr² / Σ(y − r)²)`，参考全为零的帧不计。
- 频带能量误差：每帧对 `r` 和 `y` 加 2048 点周期 Hann 窗做 FFT，按 IEC 61260-1 十进制 1/3 倍频程累加频点功率，
  取 `10 log10(E_y / E_r)`。中心频率为 `1000 × 10^(x/10)` Hz，x = −17…13，边界为 `1000 × 10^((2x ± 1)/20)` Hz。
  参考能量比该帧带内总能量低 30 dB 以上的频带不计。FFT 频点间隔为 23.4375 Hz，标称 20、31.5、40、80 Hz
  四个频带内没有频点。报告列出这四个未测频带，频带误差汇总和门限仅适用于有频点的频带。
- 汇总给出整体 SNR，逐帧 SNR 的最小值、中位数和最大值，频带能量误差的范围，以及参考、输出和其余声道的峰值。
- 输入为数字静音时，输出窗口内所有声道的每个采样都须为 0。例程遇到非零采样会报告总数，并以失败状态退出。

**记录。** 每个信号和比例因子记录汇总结果。逐帧输出保存在本地 `artifacts/`，不提交。

## 后续验收

- **M1 的实现顺序**：
  - bit writer 和 CRC（不依赖码表，CI 覆盖）；
  - TOC、presentation、子流组、presentation 子流和两种封装的语法写出；
  - ASF 长帧编码（依赖码表，本地运行）；
  - 独立解码验收。
- **进入 M2 的条件**：
  - M1 四层验收全部通过并留有记录。
  - 读完 OAMD 相关条款（`TS103190-2:v1.3.1:5.9`、`TS103190-2:v1.3.1:6.2.8`、`TS103190-2:v1.3.1:6.3.9`），
    确定控制数据延迟对 OAMD 时序的影响。
  - 直接编码对象受 `md_compat` 的 track 数限制：表 55 中，`md_compat = 3` 时含对象的 presentation 最多 10 个 track。
    所以 M2 只作为元数据链路的验证配置，不直接对应 L3/L4 预算。
- **进入 M3 的条件**：
  - M2 验收通过。
  - 静态下混的核心是 5.0 或 5.1 声道元素（`TS103190-2:v1.3.1:6.2.3.4`），需要在 M1 的单声道 ASF 之上
    实现多声道元素，并接入 A-JOC 码本（附件 `ts_103190_tables_part2.c`）。

## 未决问题

- `b_presentation_core_differs` 的取值，见第 8 条。
- 两个子流的顺序在解码器实现上有没有约束。
- 固定的 dialnorm 在各解码器上会触发怎样的响度处理。
- `TS103190-2:v1.3.1:C` 示例中的 `version=02.01.03` 被说明为 bitstream_version = 1，与字段值 02 不一致。
  M1 按 `TS103190-1:v1.4.1:G.2` 的字段顺序写，并用独立解码器或外部码流确认。
- M1 音频验收的门限，首次实测后写入。
