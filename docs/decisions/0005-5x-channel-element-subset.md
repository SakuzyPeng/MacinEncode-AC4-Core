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
   - 两个子流按字节对齐后的长度合计最多 8192 字节。这个上限来自下文的参考播放器实测。TOC 只计入调用方设置的整帧字节上限。
     载荷超限时返回 `FiveOnePayloadTooLarge`，报告实际字节数和上限。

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
   - `presentation_v1_channel_groups = 0x000047`，置 L/R（组 0）、C（组 1）、Ls/Rs（组 2）和 LFE（组 6）。
   - `b_presentation_core_differs = 0`，随后写 `b_presentation_filter`。
   - `ac4_substream_group_dsi` 写 `b_channel_coded = 1`、`n_substreams = 1`、`dsi_sf_multiplier = 0`、
     `b_substream_bitrate_indicator = 0`，`dsi_substream_channel_groups` 与 presentation 的声道组相同。
   - `AC4SampleEntry.channelcount = 2`。三个字段的依据、互操作偏离及实现进度见 [ADR-0006](0006-mp4-channel-signaling.md)。

7. **输入与时间。**
   - 输入为 6 路 48 kHz PCM，按 L、R、C、LFE、Ls、Rs 排列，与 WAVE 的 5.1 声道顺序一致，属于工程选择。
   - 六个声道共用 M1 的分帧、MDCT 窗和帧原点。MP4 按整轨裁剪量 `D = 3392` 呈现 `[D, D + N)`。
     未裁剪同步帧按各解码器实测的偏移对齐，LFE 的输出峰位单独记录。
   - 量化采用 M1 的验收配置，即块自适应，上限 160 和 136，每个声道独立选比例因子。

8. **能力描述**，对应 ADR-0002 第 3 条：

   | 项目 | 5.1 子集 | 依据 |
   | --- | --- | --- |
   | 采样率与帧长 | 48 kHz、2048 个采样、`frame_rate_index = 13` | ADR-0002 第 2 条 |
   | 声道 | L、R、C、Ls、Rs 五个全带声道加一路 LFE | 第 1 条 |
   | 全带声道 | 各自独立的 ASF 长帧编码，不做联合立体声 | 第 3 条 |
   | LFE | 按未量化带外功率预检，最多传前 7 个比例因子带 | 第 4 条 |
   | 帧载荷 | 音频与 presentation 子流合计 ≤ 8192 字节 | 第 2 条，DRP 实测 |
   | 元数据 | 无对象与 OAMD，presentation 的下混与响度校正字段均写缺省 | 第 3、5 条 |

## LFE 输入预检复核

在 `abfe22b` 的 `LongFrameMdct` 上按第 4 条检查 `m1_signals` 的 −6 dBFS 标准正弦。
100 Hz 的 49 个分析窗全部通过，最大带外功率占比为 0.101%。只取前 2049 个采样时，三个窗也全部通过，最大占比为 0.104%。
997 Hz 各窗的占比均超过 99.6%，首个超限帧为 0。将同一 997 Hz 输入的峰值缩放到 −90 和 −110 dBFS，
前者在第 0 帧被拒绝，后者通过绝对底限。数字静音的两项功率均为零。

## 编码器实现与结构自查

`frame` 模块的 `write_five_one_frame` 按第 2、3、5 条写帧，`mp4` 模块的 `write_five_one_mp4` 按第 6 条封装，
`five_one_encoder` 模块的 `FiveOneEncoder` 按第 4、7 条编码，`five_one_encode` 例程读取六声道 WAV 写出两种封装。
以下结果取自提交 `b583486`。

- **语法向量。** 测试外另写了一个 Python 位级原型，按语法表实现。它先复现 M1 正例帧和 M1 的 `dac4`，再给出 5.1 的三组向量：
  - 全零谱帧，六个声道各用不同的 `reference_scale_factor`，从字节中能读出 LFE、[L, R]、[Ls, Rs]、C 的写出顺序；
  - 合成谱帧，C 的 `max_sfb = 5`、LFE 的 `max_sfb = 7`，用来检查 `spec_frontend` 的位置，以及 6 位和 3 位 `max_sfb[0]` 的位置；
  - 5.1 的 `dac4`：`20ba01600000001fffffffe0010ef9000009000011e501000008e000`。

  写帧器和封装与这些向量逐字节一致。LFE 谱的 `max_sfb` 为 8 时，写帧返回 `LfeBandsOutOfRange`。
- **与 M1 逐位对照。** 测试中另写了读回器，按语法表分别从 M1 的 `single_channel_element` 和 5.1 的
  `5_X_channel_element` 中取出各声道的谱数据。
  - 五个全带声道各用不同的宽带 PCM，中置不静音。各声道逐帧读回的谱数据与同一 PCM、同一上限的 M1 块自适应编码相同。
    C 的 `spec_frontend` 和各声道的 `b_long_frame` 都按语法读回。
  - LFE 用 60 Hz 正弦，逐帧读回 `max_sfb[0] ≤ 7`，第 28 条谱线起没有非零量化值。
  - 输入切成 1、480、2048、4097 个采样的片段送入时，输出与整段送入逐字节相同。
- **LFE 预检。** 单元测试的功率参考值由测试外的 numpy 程序另算，其中 KBD 窗和 MDCT 都按公式直接求和。
  Rust 实现与下列参考值的相对差均小于 10⁻⁵。

  | 输入 | 分析窗数 | 参考值 |
  | --- | ---: | --- |
  | 100 Hz、−6 dBFS，98,304 个采样 | 49 | 最大带外占比 1.006034 × 10⁻³；第 0 帧 `P = 0.1255330`、`P_out = 1.262904 × 10⁻⁴` |
  | 同一正弦的前 2049 个采样 | 3 | 最大带外占比 1.039967 × 10⁻³ |
  | 同一正弦的前 100 个采样，反复延拓 | 2 | 最大带外占比 6.000971 × 10⁻³ |
  | 997 Hz、−6 dBFS，98,304 个采样 | 49 | 最小带外占比 0.9966215；在第 0 帧拒绝，报告 `P = 0.1255330`、`P_out = 0.1251089` |

  另测了绝对底限：同一 997 Hz 缩到峰值 −90 dBFS 时在第 0 帧拒绝，缩到 −110 dBFS 时通过，数字静音也通过。
  只在 `[10240, 12288)` 出现的 997 Hz 突发在第 5 帧被拒绝，此前的 5 帧照常写出。
- **结构自查。** 用 `five_one_encode` 按上限 160 和 136 编码两组 48 kHz 六声道 32 位浮点 WAV，声道掩码 0x3F。
  - `tones.wav` 有 98,304 个采样。L、R、C、Ls、Rs 分别为 997、5000、220、3000、12000 Hz 的 −6 dBFS 正弦，
    LFE 为 60 Hz、−10 dBFS 的正弦，写法与 `m1_signals` 相同。
  - `pulses.wav` 有 48,000 个采样。L、R、C、Ls、Rs 依次在采样 4800、9600、14400、19200、24000 放一个幅度 0.5 的单采样脉冲，
    LFE 在采样 28800 放一个峰值 0.5、σ 为 127 个采样的高斯脉冲。

  两组输入都通过 LFE 预检，分别写出 50 帧和 26 帧，`D = 3392`。读取方式与 ADR-0004 的结构层复核相同，都不与编码器共享代码：
  - Python 读取器逐帧读两种封装的 TOC，四份文件共 152 帧。每帧码流版本均为 2，序号连续，都是 I 帧，`md_compat = 1`，
    `channel_mode = 0b1110`，有两个子流。
  - 用 FFmpeg 6.1.1 的 libavutil 58.29.100 复算 152 个同步帧的 CRC，余数均为零。
  - 同版本的 `ffprobe` 读出 6 声道、48 kHz。MP4 的包数据逐一等于同步帧中的 raw 帧，每个包都带关键帧标志。
  - MediaInfoLib 24.12 在两种封装中读回每个 TOC 的版本和序号，首帧的 `channel_mode` 读作 4 位的 5.1。
    MP4 读回 `channelcount = 6`、`dsi_presentation_ch_mode = 4`。presentation 和子流的 24 位声道字段（6 位保留位加 18 个声道组）
    都读作 `0x000047`，并解读为 L R C LFE Ls Rs。后续从外部 5.1 码流读回了相同的掩码。[ADR-0006 外部码流与复测](0006-mp4-channel-signaling.md#外部码流与复测)
  - MacinDecode-AC4-Core `15f2975` 的 `macinac4 trace` 和 `inspect` 只作交叉验证。8 份文件的 TOC、拓扑和音频子流都没有解析失败，
    MP4 的 `dac4` 与首个 TOC 的字段比对一致，声道组读回 0、1、2、6，问题列表为空。

  | 文件 | 字节数 | SHA-256 |
  | --- | ---: | --- |
  | `tones.wav` | 2,359,364 | `b16b04beeaa66582a469b763ccb1e7b0759aecb2115a28006b0d0b8b191f0036` |
  | `pulses.wav` | 1,152,068 | `28036607691505c5062f3924e5ca3233a139c9929313b23aab735deee40c0d85` |
  | 上限 160 的 `tones.ac4` | 9,968 | `645b2b18b427d33090a1b1e61db6d4ca403ac1af17505c48c1e7e4ec2d60463c` |
  | 上限 160 的 `tones.mp4` | 10,485 | `16ed5b07d354ae261d8bf5fc14283c72507cacfbed003e70dcbc4485651e8da6` |
  | 上限 160 的 `pulses.ac4` | 30,923 | `1ba728ce5736038fa98b9312dc27c9fd3c7f07465de19849a052e4f7a95215aa` |
  | 上限 160 的 `pulses.mp4` | 31,488 | `96df54f80634f930c34bb62ef04b64c704024d71d8ce4ae8b4c0b5b63e400488` |
  | 上限 136 的 `tones.ac4` | 38,668 | `888f282ed09c82bb8972f41aca16d374a6ae51a5afc318ab6ed43b8e464e1fd5` |
  | 上限 136 的 `tones.mp4` | 39,185 | `ea2d244d4d4112a51ebebc7263e6881d17d6b450ff8122838c678093b76a4623` |
  | 上限 136 的 `pulses.ac4` | 30,940 | `73b748a81991e32cf325c8c395f807288d46b07473a7a881fcd52b38bf4c8d61` |
  | 上限 136 的 `pulses.mp4` | 31,505 | `0f9f203b935fb22b935b00005be2307d718db12b933f24d2660dd182a4e6f118` |

  哈希在 Linux x86_64 上得到。两个 WAV 由 numpy 生成，跨平台重新生成时先核对其哈希。
  以上为加入载荷上限和 ADR-0006 样本条目之前的结构自查记录。上限 136 的 `tones.wav` 会触发下节的载荷限制。
  其余三份 MP4 可重新生成，即上限 160 的 `tones.mp4`、`pulses.mp4` 和上限 136 的 `pulses.mp4`。
  这三份 MP4 与旧文件的差异限于 `channelcount` 和 `dac4` 内容。新哈希见 [ADR-0006 的实现与读回](0006-mp4-channel-signaling.md#实现与读回)。

## 子流载荷的互操作边界

在 macOS arm64 上用 `6e0efc5` 的编码器和上限 160 编码 48,000 个采样的六声道 float32 WAV。
L、R、C 分别在采样 4800、4813、4826 放单采样脉冲，L 和 R 的幅度均为 0.5，其余位置和声道为零。
Dolby Reference Player 4.3.0.19350 按 ADR-0003 的 5.1 设置解码，Librempeg 版本和未裁剪同步帧的对齐方式也沿用 ADR-0003。

| C 脉冲幅度 | 第 2 帧 TOC 字节数 | 两个子流合计字节数 | DRP 的 MP4 输出在采样 4800 的 L 幅度 |
| ---: | ---: | ---: | ---: |
| 0.001801 | 13 | 8192 | 0.375061 |
| 0.001803 | 13 | 8193 | 0 |

C 的幅度提高到 0.5 时，DRP 对同步帧和 MP4 均输出整段六声道静音。Librempeg 从同步帧还原了三个脉冲，
扣除该解码器的 2625 采样延迟后，峰位依次是 4800、4813、4826。
据此将 8192 字节定为本子集的兼容边界。上表的 8193 字节用例、三路 0.5 脉冲以及结构自查中上限 136 的
`tones.wav` 均触发超限，后者在排空第 48 帧时触发。

## 六声道脉冲的时间复测

用上文的 `pulses.wav` 在上限 136 和 160 下复测，输入的 LFE 高斯脉冲峰值位于采样 28800。
下表先按解码器和封装扣除已知偏移，再取各声道绝对幅度最大的采样。并列峰位全部保留。

| 解码器与封装 | 扣除的采样数 | L、R、C、Ls、Rs 峰位 | LFE 峰位 |
| --- | ---: | --- | --- |
| DRP 4.3.0.19350，MP4 编辑列表 | 0 | 4800、9600、14400、19200、24000 | 上限 160 为 28797，上限 136 为 28797 和 28798 |
| Librempeg `4b7d0bf`，未裁剪同步帧 | 2625 | 4800、9600、14400、19200、24000 | 两档均为 28800 |

DRP 对上限 160 的未裁剪同步帧扣除 3392 个采样后，六路峰位与对应 MP4 相同。五个全带声道均落在输入位置。
DRP 的 LFE 首个峰值提前 3 个采样，这一差异保留为时间层待核对项。两档脉冲和上限 160 的多音共六份封装在
macOS arm64 上复现了结构自查表中的 Linux 哈希。

## 后续验收

沿用 ADR-0003 第 12 条的四层验收，以下为新增或改动：

- **结构**：独立解析器读回码流版本 2、一个 presentation、`md_compat = 1`、`channel_mode = 0b1110` 和两个子流。
  `dac4` 读回 `dsi_presentation_ch_mode = 4` 及声道组，与 TOC 一致。核对两种 MIME 声明的版本和兼容级与码流一致。
  两种封装的实解帧数、解析错误和同步帧 CRC 错误均按 M1 的方法记录。
- **时间**：在六个声道的不同采样位置各放一个脉冲，独立编码。每个脉冲只在对应输出声道出现。按上表的固定偏移对齐后，
  以各声道的输入峰位为目标。LFE 使用通过第 4 条预检的带限脉冲，单列并列峰及其相对输入峰位的偏差。
- **音频**：五个全带声道分别用 M1 的标准信号，门限沿用 M1 块自适应配置的 SNR 与频带口径。LFE 另用通带内的低频正弦和带限噪声验收。
  两档量化上限都须能编码上述 100 Hz 正弦，在第 0 帧拒绝 −6 dBFS 的 997 Hz 正弦，并从合格码流逐帧读回 `max_sfb[0] ≤ 7`。
- **确定性**：Linux x86_64 与 macOS arm64 的两种封装逐字节相同，以码流哈希回归。
- **独立解码器**：DRP 按 5.1 输出直接比较声道，记录是否有下混或重映射。Librempeg 已解码本子集的六声道脉冲，后续音频验收沿用其原生 5.1 输出。

## 未决问题

- DRP 的 LFE 首个峰值比输入提前 3 个采样，其来源仍待核对。[六声道脉冲的时间复测](#六声道脉冲的时间复测)
