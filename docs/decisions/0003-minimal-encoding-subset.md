# ADR-0003：首个编码子集 M1

- 状态：Proposed
- 日期：2026-11-25

## 背景

README 推进顺序的第 1 步，是明确最小编码子集、输入契约和独立参考验收方法。
[ADR-0002](0002-input-timeline-and-capability-profile.md) 的后续验收也要求：定义最小子集时，一并交付帧映射规则、
标明依据的能力描述和验收用例。

本决定定义首个验收子集 M1，并给出后两个阶段的目标和进入条件。M1 只做声道式单声道，先用独立解码器验收码流结构、
时间对齐和 ASF 核心编码；对象元数据和 A-JOC 在此基础上逐步加入。规范版本和文件以
[spec/MANIFEST.json](../../spec/MANIFEST.json) 为准，下文条款引用都针对这些文件。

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
     - `emdf_info`：`emdf_version = 0`（`TS103190-1:v1.4.1:4.3.3.6.1` 的规定值）；`key_id = 0`，规范未定义其语义，
       取 0 属于工程选择；不带 EMDF 载荷子流；`emdf_reserved` 的两个长度字段都为 0（`TS103190-1:v1.4.1:4.2.14.15`）。
       表 80 语法框的标题印成了 `emdf_protection()`，本决定按条款标题和 `TS103190-1:v1.4.1:4.3.15.3`，理解为 `emdf_reserved()`。
     - `ac4_sgi_specifier` 写 `group_index = 0`。
   - 每个 presentation 都带 `ac4_presentation_substream_info`（`TS103190-2:v1.3.1:6.2.1.12`）：`b_alternative = 0`、
     `b_pres_ndot = 1`、`substream_index = 1`。
   - `ac4_substream_group_info`（`TS103190-2:v1.3.1:6.2.1.6`）：`b_substreams_present = 1`、`b_hsf_ext = 0`、
     `b_single_substream = 1`、`b_channel_coded = 1`、`b_content_type = 0`；`bitstream_version = 2` 时 `sus_ver = 1`。
   - `ac4_substream_info_chan`（`TS103190-2:v1.3.1:6.2.1.8`）：`channel_mode = 0b0`（单声道，表 56）、
     `b_sf_multiplier = 0`、`b_bitrate_info = 0`、`b_audio_ndot = 1`（`frame_rate_factor = 1`）、`substream_index = 0`。
   - `substream_index_table`（`TS103190-1:v1.4.1:4.2.3.11`）：
     - `n_substreams = 2`。`n_substreams` 不为 1 时 `b_size_present` 固定为 1，两个子流都写大小。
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

   这些工具的开关位都写关闭值，编码器也不提供开启它们的接口。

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
         `b_program_id = 0`。
       - `ac4_bitrate_dsi`：`b_wait_frames = 0` 时 `bit_rate_mode = 3`（`TS103190-2:v1.3.1:E.7.1`）；
         `bit_rate = 0` 表示未知，`bit_rate_precision = 0xFFFFFFFF`。按 Annex B 计算码率放到码率控制之后。
     - `ac4_presentation_v1_dsi`（`TS103190-2:v1.3.1:E.10`）：
       - `presentation_config_v1 = 0x1F`、`md_compat = 0`、`b_presentation_id = 0`。
       - `dsi_frame_rate_multiply_info = 0`、`dsi_frame_rate_fractions_info = 0`（表 E.12、表 E.13）。
       - `presentation_emdf_version = 0`、`presentation_key_id = 0`。
       - `b_presentation_channel_coded = 1`、`dsi_presentation_ch_mode = 0`。
       - `presentation_v1_channel_groups` 只置 C（伪代码 E.3），对应 CICP 1（表 G.1）。
       - `b_presentation_bitrate_info = 0`，`b_alternative = 0`。
     - `ac4_substream_group_dsi`（`TS103190-2:v1.3.1:E.11`）：`n_substreams = 1`、`dsi_sf_multiplier = 0`
       （`TS103190-1:v1.4.1` 表 E.5d），`dsi_substream_channel_groups` 同样只置 C。
     - MIME codecs 写 `ac-4.02.01.00`（`TS103190-2:v1.3.1:E.13`）。
     - `b_presentation_core_differs` 有歧义。`TS103190-2:v1.3.1:E.10.2` 按字面规定 `pres_ch_mode_core` 为 −1 时写 true，
       单声道正是这种情况，但这与字段含义"允许核心解码或完整解码"相反。M1 暂按字面写 true，
       `b_presentation_core_channel_coded = 0`，列为待核对。
     - MP4 写一个 EditListBox 补偿已知的编码延迟。这一机制来自 CMAF 条款 `TS103190-2:v1.3.1:H.1.4.2`，
       用在普通 MP4 上是工程选择。同步帧没有对应机制，延迟只记入编码结果。

9. **编码延迟。**
   - 端到端延迟由编码器的分帧对齐、MDCT 重叠和解码器帧对齐三部分组成。
     23.4375 fps 下，帧对齐工具固定延迟 352 个采样（表 188，`TS103190-1:v1.4.1:5.6.2`）。
   - 同一张表规定控制数据延迟 1 帧。M2 的 OAMD 时序要一并考虑这一点。
   - 编码器按 ADR-0002 第 1 条报告总延迟，并在末尾补齐足够多的帧，保证最后一个输入采样能被解码输出。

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
      - 至少一个与本项目没有共同实现来源的解码器，对同步帧和 MP4 两种封装都能解析全部帧且不报错。
      - 解码器的名称、版本、来源和设置记入验收记录。
    - **时间**：
      - 在已知采样位置放一个脉冲，解码后应出现在"该位置加报告延迟"处。
      - 按报告延迟对齐后，解码输出长度不少于输入长度。
      - 不用互相关搜索对齐。
    - **音频**：
      - 测试信号：多个频率和电平的正弦、扫频、粉噪、瞬态和数字静音。
      - 在给定量化设置下，比较解码输出与输入的逐帧 SNR 和频带能量误差。
      - 门限在首次独立解码实测后写入本决定，测试方法先固定下来。
      - 数字静音输入预期解码为数字静音。
    - **确定性**：同一输入和配置，在 Linux x86_64 和 macOS arm64 上产出逐字节相同的码流（ADR-0002 第 7 条），
      用码流哈希做回归。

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
