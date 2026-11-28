# ADR-0006：MP4 声道组、样本条目声道数与核心解码标志

- 状态：Accepted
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

## 实现与读回

`85e0699` 之前，封装器的两个声道组字段已与上表一致，但 `channelcount` 在 M1、M2、5.1 中依次写 1、2、6，
三个子集都写 `b_presentation_core_differs = 1`，并追加一位 `b_presentation_core_channel_coded = 0`。
`85e0699` 起按上表改写这两项。省掉的一位由 presentation 末尾的字节对齐吸收，`dac4` 的长度和 `pres_bytes` 都不变。

- **`dac4` 向量。** 三组测试向量取自测试外的 Python 位级原型。原型只按 E.6.1、E.7.1、E.10.1、E.11.1 的语法表编写，
  先用旧取值复现了此前的四个向量，再写出新向量，并按同一组语法表独立读回各字段和对齐位置。

  | 子集 | `ac4_dsi_v1` |
  | --- | --- |
  | M1 单声道 | `20ba01600000001fffffffe0010ef80000080000008a020000008000` |
  | M2 单对象 | `20ba01600000001fffffffe00108f900000100410000` |
  | M2 双对象 | `20ba01600000001fffffffe00109f90000010081010000` |
  | 声道式 5.1 | `20ba01600000001fffffffe0010ef9000009000011ca02000011c000` |

- **只改动两处。** 用新封装器重写了六份已记录的样本：ADR-0003 的 2049 采样边界脉冲、ADR-0004 的 `single` 与 `pair`，
  以及 ADR-0005 中仍在载荷上限内的三份 5.1 输出（上限 160 的 `tones`、`pulses`，上限 136 的 `pulses`）。
  六份同步帧与原记录逐字节相同。把新 MP4 的 `channelcount` 和 `dac4` 内容改回旧值后，六份 MP4 都复现了原记录的哈希。
- **MediaInfoLib 24.12。** 经 pymediainfo 7.0.1 以 `Details=1` 解析，六份 MP4 都读回 `channelcount = 2` 和
  `b_presentation_core_differs: No`。其后依次是 `b_presentation_filter`、子流组、声道组或对象标志，presentation 末尾有 1 位对齐，
  解析过程中没有报错。概要信息从码流读回 M1 为 1 声道、5.1 为 6 声道（L R C LFE Ls Rs）。
  M2 的 `single.mp4` 和 `pair.mp4` 的 `NumberOfDynamicObjects` 分别为 1 和 2。
- **FFmpeg 6.1.1。** `ffprobe` 不解析 `dac4`，声道数取自样本条目，三个子集现在都读作 2 声道。
- **MacinDecode-AC4-Core `15f2975`。** `macinac4 trace` 只作交叉验证。六份文件都不含核心布局，presentation 末尾有 1 位对齐，
  `dac4` 与首个 TOC 的字段比对一致，各项解析失败数为 0。

新封装的 MP4 哈希如下，在 Linux x86_64 上得到。边界脉冲一项纳入 `encoder` 模块的哈希回归。

| 样本 | 字节数 | SHA-256 |
| --- | ---: | --- |
| ADR-0003 边界脉冲（末采样 26213） | 1,168 | `71fe02d42711cd78c62e969fd3cefb3882b7499f995a716f931a8a5837714820` |
| ADR-0004 `single.mp4` | 3,387 | `fa4d1e37bf409e4befb9cca4ce9c1011c9a30344534d2d69af5d7bd02228d8de` |
| ADR-0004 `pair.mp4` | 5,623 | `485f5e07c7265843b347c706ecc1ca21266513971bd6c77c2afd1846bb0cc124` |
| ADR-0005 上限 160 的 `tones.mp4` | 10,485 | `3df1bbb410c6f290a7379b23f8b8462cbd75c5292d8183e574fb33d5a5c408b8` |
| ADR-0005 上限 160 的 `pulses.mp4` | 31,488 | `6e30b05d6e32082f0a2ed7655b44ebc8631b464289f1cf8d2e9731b2c12b53cd` |
| ADR-0005 上限 136 的 `pulses.mp4` | 31,505 | `9a563af94d9dc7b0fcec04c403ee4406df6bbedf7fa2d686ed0f29e268dd6191` |

在 macOS arm64 上分别用 `2ed09f1` 和 `85e0699` 重建本节的六份 MP4。DRP 4.3.0.19350 按 ADR-0003 的 5.1 设置解码，
六对输出的采样数及交错小端 PCM16 逐值一致。Librempeg `4b7d0bf` 保留 MP4 编辑列表并输出 32 位浮点 PCM，
M1 和三份 5.1 样本的前后两版输出在声道数、采样数和 PCM 值上均一致。
