# ADR-0006：MP4 声道组、样本条目声道数与核心解码标志

- 状态：Accepted（封装器待更新）
- 日期：2026-11-27

## 写入决定

对 M1、M2 与声道式 5.1，`ac-4` 样本条目的 `channelcount` 统一写 2。声道或对象的组成由帧内 TOC 和 MP4 的 `dac4` 描述。

| 子集 | `presentation_v1_channel_groups` | `dsi_substream_channel_groups` | `channelcount` | `b_presentation_core_differs` |
| --- | --- | --- | ---: | ---: |
| M1 单声道 | `0x000002`（C） | `0x000002` | 2 | 0 |
| M2 直接动态对象 | 省略 | 省略 | 2 | 0 |
| 声道式 5.1 | `0x000047`（L、R、C、LFE、Ls、Rs） | `0x000047` | 2 | 0 |

M2 的 presentation 和子流组都走对象分支，两个声道组字段各占 0 位。三个子集写完 `b_presentation_core_differs = 0`
后直接写 `b_presentation_filter`，省略 `b_presentation_core_channel_coded` 和 `dsi_presentation_channel_mode_core`。
后续 A-JOC 和具有独立 core 的沉浸式声道配置需按各自的 presentation 单独确定核心解码标志。

## 取值依据

1. **5.1 的 LFE 占组 6。** 按 `TS103190-2:v1.3.1:E.10.2`、`TS103190-2:v1.3.1:E.11.2` 和表 A.27，L/R、C、Ls/Rs、LFE 分别置位 0、1、2、6。
   E.10.3 伪代码 E.3 对普通 5.1 只置前三组。本项目采用四组齐全的掩码，与表 G.1 的映射一致，`0x000047` 对应 CICP 6（5.1），
   `0x000007` 对应 CICP 5（5.0）。[ETSI 表 A.27](https://www.etsi.org/deliver/etsi_ts/103100_103199/10319002/01.03.01_60/ts_10319002v010301p.pdf#page=214) · [ETSI 表 G.1](https://www.etsi.org/deliver/etsi_ts/103100_103199/10319002/01.03.01_60/ts_10319002v010301p.pdf#page=249)
2. **样本条目声道数采用 Dolby 的交付约定。** `TS103190-2:v1.3.1:E.4` 表 E.3 建议编码端写首个 presentation 的输出声道数，并要求解码端忽略该值。
   Dolby AC-4 Online Delivery Kit 1.6 对复用器明确指定 `channelcount = 2`。六声道节目仍由 `dsi_presentation_ch_mode = 4`
   和两处声道组标识。[ETSI 表 E.3](https://www.etsi.org/deliver/etsi_ts/103100_103199/10319002/01.03.01_60/ts_10319002v010301p.pdf#page=223) · [Dolby 的 MP4 样本条目指南](https://ott.dolby.com/OnDelKits/AC-4_Online_Delivery_Kit_1.6/Documentation/Dolby_AC4_spec/help_files/topics/c_signaling_ac4_in_iso.html)
3. **核心解码标志采用互操作取值。** 按 `TS103190-2:v1.3.1:6.3.3.1.28` 表 71 与伪代码 26，三个子集的 `pres_ch_mode_core` 都为 −1。
   E.10.2 表 E.11 的编码栏在此条件下明文要求 `b_presentation_core_differs = 1`，而 Dolby 公开复用器在相同条件下写 0。
   本项目选择 0，并将其记录为对该版表 E.11 编码栏的互操作偏离。[ETSI 表 E.11](https://www.etsi.org/deliver/etsi_ts/103100_103199/10319002/01.03.01_60/ts_10319002v010301p.pdf#page=233) · [Dolby 复用器的位写入逻辑](https://github.com/DolbyLaboratories/dlb_mp4base/blob/dbc2a9721ae2724591a4b594d19a60423e511cd0/src/esparser/parser_ac4.c#L2450-L2474)

## 外部码流与复测

- 用 `mediainfo --Details=1` 读取 Dolby Media Encoder 的原生 5.1 样本 `master_ac4_dme_channel_5_1_128K.m4a`
  （SHA-256 `6f74ff3c1ca93311b6b92bac9265d8e3c6e03796ab5fc5318888b04b7ae502a2`），读回的两处掩码均为 `0x000047`，
  `channelcount = 2`、`core_differs = 0`。同组 5.1.4 样本则写 `core_differs = 1`、`core_channel_coded = 1` 和 `dsi_presentation_channel_mode_core = 3`。
- 用 GPAC 26.02 的 `MP4Box -add INPUT.ac4 -new OUTPUT.mp4` 分别重封装 M1、双对象 M2、声道式 5.1。三份文件的 `core_differs` 均为 0，
  5.1 的两处掩码均为 `0x000047`。GPAC 写出的 `channelcount` 依次为 1、1、6。
- 在 `102db3c` 上按 ADR-0005 的六声道脉冲位置生成 48 kHz PCM16。五个全带脉冲幅度均为 16384，LFE 高斯脉冲的峰值为 16384、σ 为 127 个采样，按最近偶数舍入为整数。
  以上限 160 编码，`mdat` 载荷的 SHA-256 为 `c9ffd28828b020033aff0dbcc72a77d1b52449b7602fe494cf00e4731360fb90`。固定媒体样本和编辑列表，
  交叉设置 `channelcount ∈ {2, 6}` 与 `core_differs ∈ {0, 1}`，按各分支写条件位并重新对齐。DRP 4.3.0.19350 按 ADR-0003 的 5.1 设置
  解码四份 MP4，每声道均为 48,000 个采样，交错小端 PCM16 的 SHA-256 均为 `e92e56ab6320bf678ead2f985da53e8be48b1419a0c89bdeb40608bfac55ec93`。

## 实现状态

截至 `102db3c`，封装器的两个声道组字段已与上表一致。`channelcount` 在 M1、M2、5.1 中依次写 1、2、6，
三个子集均写 `b_presentation_core_differs = 1` 并追加一位 `b_presentation_core_channel_coded = 0`。
落实本决定时需从 MP4 读回上表各字段，复核条件位之后的子流组与字节对齐，并更新受影响的 `dac4` 向量和 MP4 哈希。
