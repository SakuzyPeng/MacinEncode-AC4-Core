# MacinEncode-AC4-Core

独立的实验性 AC-4 编码器项目 · Rust 2024 · MSRV 1.98 · 禁用 unsafe

**开启 `spec-tables` 后，可将 48 kHz 单声道 PCM 实验性地编码为 M1 同步帧和 MP4。**
Dolby Reference Player 已验证两种封装的正弦电平、数字静音和边界脉冲，实测未裁剪延迟为 3392 个采样。
在块自适应上限 160 和 136 下，Dolby Reference Player 和 Librempeg 均通过了 M1 音频验收的 11 个标准信号。
M1 的结构、时间、音频和确定性四层验收均已通过。扩展瞬态用例仍有频带误差超限。 [ADR-0003](docs/decisions/0003-minimal-encoding-subset.md)

**M2 可把 1 或 2 个直接编码对象连同 OAMD 编成两种封装，已通过 ADR-0004 限定的验收。** 九个场景通过结构检查，前角坐标已核对。固定正前对象的 11 个标准信号在 DRP 默认模式和 ICLForge 上均通过 136、160 两档音频门限，82 个用例的两种封装跨平台逐字节相同。
增益渐变须按编码时选择的步数约定解释。`ramps r+1` 的六个用例按 `R + 1` 回放 OAMD 后与输入逐采样吻合，`ramps r` 的渐变已在 ICLForge 上验证。
随机访问已核对入口的绝对元数据及指定区间内的 PCM。DRP 显式 `objects` 模式直接播放短片仍有首尾偏差。在 11 个固定对象用例中，给已编码的同步流前置一帧同配置静音，再渲染并裁剪，六声道 PCM 均与默认模式播放原 MP4 逐值相同。[ADR-0004 独立解码验收](docs/decisions/0004-direct-object-subset.md#编码器输出的独立解码验收) · [短片导出与冷启动复核](docs/decisions/0004-direct-object-subset.md#短片导出与随机访问复核)

**声道式 5.1 可把六声道 PCM 编成两种封装，作为 M3 的前置子集。** 在上限 136 和 160 下，五个全带声道在 DRP 和 Librempeg 上各通过 110/110 项音频检查。LFE 的 60、100、200 Hz 和带限噪声通过。300 Hz 整周期输入按原始 PCM 比较时，首尾帧 SNR 低于 20 dB，不量化的 28 线截断也是如此。macOS arm64 与 Linux x86_64 的 246 份输出逐字节相同。 [ADR-0005 六声道验收](docs/decisions/0005-5x-channel-element-subset.md#六声道音频与跨平台哈希验收)

按 28 线带限参照复测边界帧，五种历史 LFE 输入的两档在两台解码器上均通过。另测的 80 和 160 采样 300 Hz 余弦虽能编码，中间一半的 RMS 仍分别比原始 PCM 低约 12.5 和 4.5 dB。[5.1 LFE 边界与短片复测](docs/decisions/0005-5x-channel-element-subset.md#lfe-边界与短片复测)

**M3 可把 1 到 15 个动态对象编成静态 5.0 核心的 A-JOC 同步帧和 MP4。** 五个锚点已通过 DRP 实解。路由分离的四组同带弱对象在稳态与单编参照逐采样一致。7、15 对象的换行与衰减负对照均检出了指定对象。共享环绕用例在上限 160 的核心差分中已有约 70° 相位偏差。固定中置的 65 个整数增益中，15 档在 DRP 达到 ±0.10 dB，与细量化预测一致。两平台 106 次成对编码的同步流与 MP4 均逐字节相同，按输出哈希去重后为 102 组。[ADR-0008 定向复测](docs/decisions/0008-restricted-ajoc-subset.md#编码器输出的定向复测) · [参数时序、共享环绕与定位起播](docs/decisions/0008-restricted-ajoc-subset.md#静态核心遗留问题复核)

**M4-1 已实现五点动态下混，M4-2 已写出最小长帧 A-SPX。** 核对的 12 份 Dolby A-JOC 样本均使用动态下混和长帧 A-SPX，核心全带路数为 5、7、9 或 11。其中 11 份重建 20 个全带对象加 LFE，DME L3 的一份重建 15 个加 LFE。[子集设计与验收条件（ADR-0009，Proposed）](docs/decisions/0009-mainstream-ajoc-route.md)

M4-1 测试逐字节复现了 20 条历史 SIMPLE 码流。`write_ajoc_frame` 直接复现其中 8 条时序对照，测试辅助函数构造其余 12 条，含一条依赖帧负对照。对五锚点、同带双对象和 15 对象位置跳变场景，DRP 的完整及 5.1 核心输出、ICLForge 的对象 PCM 均与静态核心逐采样一致。[M4-1 实现与自查](docs/decisions/0009-mainstream-ajoc-route.md#m4-1-实现与自查) · [编码器输出复测](docs/decisions/0009-mainstream-ajoc-route.md#m4-1-编码器输出复测)

M4-2 的 6 条历史 A-SPX 对照均已逐字节复现。公开写帧器直接复现 4 条时序对照，测试辅助函数按历史缺省 trim 构造另外 2 条高频对照。编码器按输入能量估计子带 59–61 的包络和噪声底。ICLForge 实解中置对象，两档稳态噪声的目标带能量偏差均为 −0.41 dB，复制源缺失时的两组偏差均在 0.68 dB 以内。[M4-2 实现与实解记录](docs/decisions/0009-mainstream-ajoc-route.md#m4-2-编码器输出复测)

**M5 动态五点核心的独立 LFE 已通过 ADR-0010 限定的验收。** 两份 OAMD 均以 LFE 为对象 0，沿用 M4 的 `dac4` 和 `md_compat = 1`。双块 OAMD 的两条正例由公开写帧器直接复现，两条负例由测试移除复用位后构造。帧率索引 13 的五条历史流和四条正式写法也已逐条核对 SHA-256。
五锚点、同带双对象和 15 对象场景加入 60 Hz LFE 后，DRP 两种渲染模式的五个全带声道和 ICLForge 的全带对象在规定窗口内均逐采样相同。五种 LFE 输入的 20 个编码组合均通过音质验收，最低帧 SNR 为 27.29 dB。DRP 在 2.0 和 5.1 输出上的 8 组 LFE trim 开关对照均逐采样相同。DRP 显式对象模式从原始同步帧直接起播时测得全带泄漏。[编码器输出复测](docs/decisions/0010-dynamic-core-lfe.md#m5-编码器输出复测) · [M5 音质、trim 与冷启动报告](docs/decisions/0010-dynamic-core-lfe.md#m5-音质与-trim-验收)
38 个正例的同步流和 MP4 在 macOS arm64 与 Linux x86_64 上逐字节相同，1660 个随机访问入口均通过独立语法读回。[跨平台与结构验收](docs/decisions/0010-dynamic-core-lfe.md#m5-跨平台与结构验收)

**M6 动态五点核心的恒定码率已通过 ADR-0011 第 6 条验收。** 编码器按实际量化重算 dry，选择能装入帧预算的最小比例因子偏移，再用 `fill_area` 补齐帧长。42 条完整码流和一个截片首帧均通过 DRP 两种模式与 ICLForge 解码，两种封装在 macOS arm64 和 Linux x86_64 上逐字节相同。13 条带 LFE 码流的节目窗口与固定量化逐采样相同。五路粉噪的 1500 kbps 整体 SNR 均高于 768 kbps。128 kbps 的全带 SNR 约为 5 dB。[ADR-0011 验收结果与音质读数](docs/decisions/0011-dynamic-core-constant-bit-rate.md#第-6-条验收)

**M7-1 的显式参数带数、稀疏矩阵和对象缺席已通过实解验收。** 269 条码流的 AC41 和 MP4 在 macOS arm64 与 Linux x86_64 上逐字节相同，11,114 个随机访问入口通过 ICLForge 冷启对照。SIMPLE 的 15 个粉噪对象中，128 kbps、无 LFE 时最差对象 SNR 从 23 带的 1.251 dB 升到 7 带的 1.440 dB。[M7-1 显式参数验收与音质](docs/decisions/0012-ajoc-parameter-side-rate.md#m7-1-显式参数验收)

**CBR 自动选带已登记七个 7 带档位。** 显式请求 `--bands auto` 后，按码率、核心、LFE、比例因子上限和参数写法精确匹配。档位涵盖 128 kbps 的稠密、稀疏和 N = 24 跨帧写法，以及 192 kbps 带 LFE 的稠密 A-SPX。其他组合及缺省调用均取 23 带。[完整档位表与音质测量](docs/decisions/0012-ajoc-parameter-side-rate.md#cbr-自动选带)

**M7-2 的入口间隔、时间差分和 OAMD 复用已通过 ADR-0012 第 7 条的验收。** 272 组正式配置的 AC41、MP4 在 macOS arm64 和 Linux x86_64 上逐字节相同。1,381 个随机访问入口经独立解码核对，其中 1,000 个 CBR 入口的对象 PCM 与保留同一量化核心的绝对参数对照逐样本相同。完整十五对象位置跳变场景取 N = 24 并开启时间差分和 OAMD 复用后，在 128 kbps、23 带下也能写出 SIMPLE、A-SPX 及其带 LFE 的码流。[验收与复跑](docs/verification/m7-2-acceptance-26df4ba/README.md) · [决策与范围](docs/decisions/0012-ajoc-parameter-side-rate.md#m7-2-实解验收)

**M8 验收基线为 `ee91e76`。** 317 组正式配置中，292 组的 AC41 与 MP4 跨平台逐字节相同，25 组在同一帧按预算拒绝。16,478 帧和 5,604 个入口经独立读回，其中 820 个跨帧编码入口与同核心绝对参数对照的冷启 PCM 逐样本一致。[分项结果与复跑](docs/verification/m8-acceptance-ee91e76/README.md)

**M8-1 动态核心的 dry 粗量化已通过码值与实解电平核对。** 显式开启后，全部对象改取表 29 的 51 级，缺省仍为细量化。七个粗量化用例的 `ajoc()` 与测试外原型逐位相同。15 个粉噪对象在 128–1500 kbps 下的 dry 减少约三分之一，128 kbps 的平均比例因子偏移降 2.02 级。按单标记模型预测，固定中置的 65 个整数增益中，误差在 ±0.10 dB 以内的档位由 15 个减至 10 个。[ADR-0013（Proposed）](docs/decisions/0013-ajoc-coarse-dry-quantization.md) · [字节统计](docs/verification/m8-1-bytes-ce2a3a5/README.md)

**M8-2 每帧两个 dry 数据点已通过实解时序与冷启动核对。** 显式开启后，两点从参数窗的时隙 0 和 16 起各按半窗估计，缺省仍为一个数据点。九个两点用例的 `ajoc()` 与测试外原型逐位相同。15 个粉噪对象的 dry 增至单点的 2.16–2.43 倍，768 kbps 下 23 带细量化的平均比例因子偏移升 2.93 级。128 kbps 下 23 带放不下两个数据点，7 带可编，偏移升 1.78 级。[ADR-0014（Proposed）](docs/decisions/0014-ajoc-two-dry-data-points.md) · [字节统计](docs/verification/m8-2-bytes-a6c311b/README.md)

**M8-3 动态核心的 wet 矩阵已通过实解，并辨认出三路去相关滤波器。** 显式开启后，与其他对象共用核心声道的对象按 dry 未能恢复的对象间二阶矩写 wet，缺省仍不写去相关器。十四个 wet 用例的 `ajoc()` 与测试外原型逐位相同。15 个粉噪对象每路去相关器的 wet 是同配置 dry 的 0.39–0.58 倍，256 kbps 下 23 带细量化写三路时平均比例因子偏移升 5.61 级。128 kbps 下 23 带细量化放不下任何去相关器，7 带可编三路，偏移升 1.98 级。[ADR-0015（Proposed）](docs/decisions/0015-ajoc-decorrelators-and-wet-matrix.md) · [字节统计](docs/verification/m8-3-bytes-929f7fc/README.md)

**M8-4 逐对象带数约简已在 27 组可编码的固定量化对照上通过 PCM 等价核对。** 显式开启后，对象的各行按表 28 展开到 64 个 QMF 子带不变时，改写写出位数最少的较少带数，缺省不约简。九个约简用例的 `ajoc()` 与测试外原型逐位相同。五个粉噪对象各占一个锚点时都写单带。逐帧入口、一个数据点时，23 带细量化稠密矩阵的 dry 从每帧 75.0 降到 6.2 字节；各配置的平均比例因子偏移最多降 0.93 级。15 个粉噪对象的各行逐带变化，细量化只在全为零行的末帧约简。[ADR-0016（Proposed）](docs/decisions/0016-ajoc-per-object-band-reduction.md) · [字节统计](docs/verification/m8-4-bytes-2a9f23e/README.md)

**M8-5 dry 估计时间平滑已登记逐对象音质、参数起伏与冷启动结果。** 显式开启后，各参数带的二阶矩按每帧前值权重 n/(n + 1) 递归平均（n 为 1–15），缺省不平滑。元数据改变时整段重置，能量相差超过 4 倍的参数带单独重置。平滑只改变参数估计，不改变码流语法。15 个粉噪对象按 23 带细量化、一个数据点编码时，逐帧入口下 n = 7 的 dry 降到不平滑时的 63–75%；N = 24 并开启时间差分和 OAMD 复用时，n = 15 降到 50–72%。平均比例因子偏移最多降 2.49 级。五个对象各占一个锚点时按增益取值，码流不变。[ADR-0017（Proposed）](docs/decisions/0017-ajoc-dry-moment-smoothing.md) · [字节统计](docs/verification/m8-5-bytes-cbfacab/README.md)

**M8-6 15–20 对象的信令和播放选择已实测，等级 7 与 7 带拥挤标记仍有限制。** 16–20 个对象时，TOC 在 4 位的对象数之后另写 `variable_bits(3)` 扩展，dac4 写实际对象数。`md_compat` 缺省取表 55 中容得下本 presentation 的最低等级：1–15 个对象为 1，与此前相同；16、17 个为 3；18–20 个为 7。也可显式指定，包括 Dolby 20.1 码流所用的保留值 4。DRP 4.3.0.19350 播放 18–20 对象的等级 7 有声探针时输出全静音；等级 4 在显式核心和对象模式下有声，常规模式仍静音。[播放复核](docs/verification/m8-review-fixes/README.md)。在 15 个粉噪对象之后补 5 个时，每补入一个对象，23 带细量化的 dry 每帧多 20.3–35.2 字节。这一场景在 128 kbps 下，23 带从 18 个对象起放不下首帧，加 LFE 时从 17 个起；7 带可编至 20 个对象。静态核心仍至多 15 个对象。[ADR-0018（Proposed）](docs/decisions/0018-ajoc-twenty-objects-and-md-compat.md) · [字节统计](docs/verification/m8-6-bytes-df1b989/README.md)

**M8-7 恒定码率帧内余量细化已完成实解、跨平台与音质对照。** 显式开启后，统一偏移选定的帧若还有填充，按细化一步减少的谱域误差占本路能量的比例，逐路改用低一级的偏移，重算 dry 并实写整帧，放得下才接受；缺省仍为统一偏移。正式例程逐字节复现了 ADR-0011 两次试验登记的 42 条探针码流，两次试验的 DRP 与 ICLForge 读数因此也是正式编码器在这些输入上的结果。15 个粉噪对象在 128 kbps、23 带下，每帧填充从 23.2 降到 5.8 字节。统一偏移为 0 的帧不细化，1500 kbps 的填充只减少 0–35.4%。[ADR-0019（Proposed）](docs/decisions/0019-constant-rate-fill-refinement.md) · [探针复现](docs/verification/m8-7-replay-fca8756/README.md) · [字节统计](docs/verification/m8-7-bytes-fca8756/README.md)

## 项目目标

从音频 PCM 和对象元数据生成能由独立参考解码器正确读取、重建的 AC-4 码流。
首条研究路线为受限的 A-JOC 对象编码，先支持预算内的场景，不要求预先实现对象聚类。

本项目拥有独立的路线图、输入模型、验证依据和发布周期。
[MacinDecode-AC4-Core](https://github.com/SakuzyPeng/MacinDecode-AC4-Core) 可作为交叉验证对象，
本仓库当前没有对它的源码、Git 路径或 crate 依赖。

## 范围与接口边界

- **对象聚类位于上游。** 原始对象或外部聚类后的场景都可成为编码输入；聚类算法可在独立项目中跨编码格式复用。
- **编码器负责下混与参数估计。** 不做聚类仍需解决 A-JOC 下混、重建参数、核心音频编码及元数据写入。
- **输入类型独立。** PCM、对象身份、元数据事件和整数采样时间线由本项目定义；不以解码器的借用视图作为输入 API。
- **共享 DSP 按实际需求提取。** 不在初始化阶段复制解码器实现，也不提前创建公共 DSP 仓库。
- **目标预算明确。** 首版计划对齐常见 A-JOC 主节目配置：L3 为 15 个全带信号加可选 LFE，L4 为 20 个全带信号加可选 LFE。bed 的全带分量计入预算，超出时明确拒绝，由上游处理。

以上预算是计划中的产品配置；不代表这些数量已经得到本项目的编码验证，也不直接等同于所有
presentation 的规范上限。实际兼容性、下混路数和可表达元数据须按选定码流配置单独验证。
范围决定见 [ADR-0001](docs/decisions/0001-independent-encoder-boundary.md)，输入时间模型、能力描述与流式输入见
[ADR-0002](docs/decisions/0002-input-timeline-and-capability-profile.md)。

## 推进顺序

1. 明确最小编码子集、输入契约和独立参考验收方法。
2. 建立有界 bit writer、所需语法写侧和结构性 round-trip 检查。
3. 打通受限核心音频编码，再连接固定下混、A-JOC 参数估计和 OAMD。
4. 通过独立参考解码和端到端质量检查后，再扩展码率控制、动态参数和输入覆盖。

阶段按实际使用的模块验收，不以解码仓库所有未决项关闭为统一前提。
涉及未决语义的功能必须取得独立依据；仅用同源编解码往返不能证明正确性。
编码器生成的媒体单独记录来源，不能替换解码项目已有的外部向量基线。

## 开发

安装 `rust-toolchain.toml` 指定的工具链。本机空间紧张时，将 `CARGO_TARGET_DIR` 指向已有共享
构建目录，或使用被忽略的 `.cargo/config.toml` 配置 `build.target-dir`；不在仓库创建独立大缓存。

```bash
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
```

目前的测试覆盖 bit writer、CRC、M1、M2 与声道式 5.1 帧语法、OAMD、两种封装和长帧 MDCT，其中包括逐字节复现 ADR-0003 互操作记录中的正例，
以及按规范 IMDCT 伪代码重建 MDCT 的输入。M2 和 5.1 的帧与 `dac4` 均与测试外的位级原型逐字节一致；元数据排块用独立的逐采样参考轨迹
和两种步数约定的渲染模拟核对。5.1 的全带声道与同一 PCM 的 M1 编码逐帧对照，LFE 预检用测试外 numpy 程序给出的功率参考值核对。
M3 的写帧器与逐对象关闭 trim 的受控码流逐字节一致，QMF 分析按伪代码逐项求和核对，静态下混的声像与测试外 Python 原型对照，
编码器每帧与从完整输入独立排出的结果对照。
例程的测试覆盖 WAV 读取、场景文件解析、音频验收信号的 SHA-256 和比较指标。
CI 使用默认 feature。本地可按需验证依赖规范资料的编码路径。

把所需部分的规范 PDF 和附件放进 `spec/`。生成脚本按 `spec/MANIFEST.json` 核对字节数与 SHA-256，需要 Python 3.9
或更新版本和 pypdf。输出目录缺省为 `$CARGO_TARGET_DIR/spec-tables`，未设置时为 `target/spec-tables`。脚本会打印绝对路径和对应的测试命令。

| 用途 | 本地规范文件 | 生成命令 | Cargo feature |
| --- | --- | --- | --- |
| M1、M2、声道式 5.1 的 ASF 谱编码 | Part 1 | `python3 tools/gen_spec_tables.py` | `spec-tables` |
| A-JOC 参数编码、M3 静态下混与 M4-2 的 A-SPX 码本 | Part 1、Part 2 和 TS 103 448 | `python3 tools/gen_spec_tables.py --tables ajoc` | `ajoc-tables` |
| 同时验证两条路径 | Part 1、Part 2 和 TS 103 448 | `python3 tools/gen_spec_tables.py --tables all` | `spec-tables,ajoc-tables` |

ASF 使用 `asf_tables.rs`，A-JOC 使用 `ajoc_tables.rs` 和 `aspx_tables.rs`。原有 ASF 码表可继续用于 M1、M2 和 5.1；旧版生成目录缺少 `aspx_tables.rs` 时，重跑 `--tables ajoc` 或 `--tables all`。
`ajoc_tables.rs` 除码本外还含 Part 2 表 28 的参数带映射、表 30、32 的细量化 dry 与 wet 值、Part 1 表 198–201 的去相关器子带区域与系数，以及 TS 103 448 表 A.3、A.8、A.7、A.5 的四种声像目标；测试构建另含表 29、31 的粗量化 dry 与 wet 值。
同时验证两者时，可在仓库根目录运行以下命令。

```bash
python3 tools/gen_spec_tables.py --tables all
export MACINENCODE_SPEC_TABLES="$(cd "${CARGO_TARGET_DIR:-target}/spec-tables" && pwd)"
cargo clippy --locked --workspace --all-targets --all-features -- -D warnings
cargo test --locked --workspace --all-features
```

这组测试核对码表来源、QMF 模型延迟和 IMDCT 的 PCM 重建，并按 ADR-0003 中独立解码过的边界脉冲核对两种封装的 SHA-256。
MP4 的样本条目按 ADR-0006 写出，与当时实测的文件只差 `channelcount` 和 `dac4` 内容。
A-JOC 参数的 Huffman 编码另与测试外原型 `tools/check_ajoc_huffman.py` 对照。两项 feature 同时开启时还会逐字节复现
九条经 Dolby Reference Player 解码的单对象受控码流，覆盖参数时序、粗细量化切换和对象增益。另有一组 15 对象码流与 M2 参照，用于检查单行标记的电平。[ADR-0008 复测方法](docs/decisions/0008-restricted-ajoc-subset.md#单对象受控码流复测)

以下命令把 48 kHz 单声道 WAV（16、24、32 位整数或 32 位浮点）编成 M1 码流，在已有目录 `OUT_DIR` 下写出与输入同名的
`.ac4` 和 `.mp4`。已存在的文件不会被覆盖。`SCALE_FACTOR` 缺省为 160。默认用固定比例因子，
加 `--adaptive` 可按每个长块的谱峰值选择比例因子。`--refine` 在块自适应基础上回放重建信号，对超限跳步的重叠长块试选更细的比例因子。
两种模式都以 `SCALE_FACTOR` 为上限。使用旧版生成的码表时，先重跑 `python3 tools/gen_spec_tables.py` 以编入 QMF 窗。
编码器将归一化 PCM 的 1.0 满幅映射为 32768 个 ASF 时域幅度单位。量化值超出范围时返回错误。
扩展 WAV 支持 PCM 和 IEEE float 的标准子格式，声道位置须为中置或未指定。

```bash
MACINENCODE_SPEC_TABLES="$PWD/target/spec-tables" cargo run --locked --release --features spec-tables --example m1_encode -- INPUT.wav OUT_DIR [--adaptive|--refine] [SCALE_FACTOR]
```

例程打印帧数、输入采样数 `N`、延迟 `D` 和首个分析窗的起点（−2048）。MP4 的编辑列表呈现 `[D, D + N)`；
同步帧没有编辑信息。在 ADR-0003 的 Dolby Reference Player 设置下，输入采样 `t` 的脉冲峰值位于未裁剪输出的 `t + 3392`。

以下命令按场景文件把 1 或 2 路 48 kHz 单声道 WAV 编成 M2 直接编码对象码流，在已有目录 `OUT_DIR` 下写出与场景文件同名的
`.ac4` 和 `.mp4`。各 WAV 的采样数须相同。对象本体按块自适应比例因子量化，`SCALE_FACTOR` 为上限，缺省为 160。
音频、OAMD 与 presentation 子流每帧合计最多 8192 字节。超出这个参考播放器实测上限时，库错误给出实际字节数和上限。
`m2_encode` 补充从 0 起算的失败帧号，并在写文件前退出。

```bash
MACINENCODE_SPEC_TABLES="$PWD/target/spec-tables" cargo run --locked --release --features spec-tables --example m2_encode -- SCENE.txt OUT_DIR [SCALE_FACTOR]
```

场景文件每行一条指令，`#` 之后为注释。`object PATH` 开始一个对象，路径相对场景文件所在目录；`position X Y Z` 和
`gain DB` 给初值；`event SAMPLE DURATION position X Y Z` 或 `event SAMPLE DURATION gain DB` 给事件。坐标为 ADR-0002 第 5 条的
输入房间坐标，可写分数 `a/b`；增益以 dB 计，`-inf` 为静音。位置只接受跳变。增益缺省只接受跳变，`ramps r` 按 ICLForge 实测的
约定、`ramps r+1` 按 TS 103 448 伪代码 19 写渐变。能力范围见 [ADR-0004 第 9 条](docs/decisions/0004-direct-object-subset.md#决策)，
无法表达的元数据在编码前报告对象序号、事件起点和原因。例程另打印帧原点 `Δ = −2048` 和 MIME codecs `ac-4.02.01.01`。
库入口为 `M2Encoder::new(config, objects)`，排块可单独用 `ObjectSchedule` 取得每帧的 OAMD。
截取对象码流时从全局 I 帧开始。混有依赖帧的 MP4 通过同步样本表给出这些入口，跨帧渐变所需的前序元数据从最近入口解码取得。
需要匹配连续解码的 PCM 时，还须为解码器保留音频预卷。 [ICLForge 冷启动实测](docs/decisions/0004-direct-object-subset.md#i-帧冷启动的元数据与本体)

以下命令把 48 kHz 六声道 WAV 编成 ADR-0005 的声道式 5.1 码流，在已有目录 `OUT_DIR` 下写出与输入同名的 `.ac4` 和 `.mp4`。
声道依次为 L、R、C、LFE、Ls、Rs，WAVEFORMATEXTENSIBLE 的声道掩码可为 0x3F、0x60F 或未指定。每个声道按块自适应比例因子量化，
`SCALE_FACTOR` 为上限，缺省为 160。LFE 须预先低通到前 7 个比例因子带（约 328 Hz）以内，否则报告首个超限帧和两个功率值，不写输出文件。
音频与 presentation 子流每帧合计最多 8192 字节。超出这个参考播放器实测上限时，编码返回错误，例程不会写出部分文件。
打印的 `D = 3392` 是整轨的 MP4 裁剪量。ADR-0005 的脉冲在 DRP 上解码时，五个全带声道准确对齐。
LFE 高斯脉冲的首峰随脉冲宽度变化，σ 为 127 个采样时提前 3 个采样。[DRP 的 LFE 相位响应](docs/decisions/0005-5x-channel-element-subset.md#drp-的-lfe-相位响应)
例程另打印 MIME codecs `ac-4.02.01.01`。库入口为 `FiveOneEncoder::new(config)`。

```bash
MACINENCODE_SPEC_TABLES="$PWD/target/spec-tables" cargo run --locked --release --features spec-tables --example five_one_encode -- INPUT.wav OUT_DIR [SCALE_FACTOR]
```

以下命令按 `m2_encode` 的场景格式把 1 到 15 路 48 kHz 单声道 WAV 编成 ADR-0008 的受限 A-JOC 码流（动态核心至多 20 路，见下文 M8-6），在已有目录 `OUT_DIR` 下写出
与场景文件同名的 `.ac4` 和 `.mp4`，需要两部分码表（`--tables all`）。默认将各对象按输入轨迹渲染到静态 5.0 下混，各路核心沿用 M1 的块自适应量化，
`SCALE_FACTOR` 为上限，缺省为 160。dry 矩阵由下混和增益前的对象本体在 `[k × 2048 − 736, (k + 1) × 2048 − 736)` 上的 QMF 二阶矩估计。
路由分离时仅使用对象占用的核心声道，共享多列时计入本帧 ASF 谱量化误差。参数采用 23 个频带、细量化和频率差分。
增益渐变只接受 `ramps r+1`，`ramps r` 返回错误。两个子流每帧合计最多 8192 字节。
固定增益对象独占一个核心声道时，若 dry 量化的预测电平偏差超出 ±0.10 dB，例程在标准错误输出报告对象序号、增益、首次帧号和预测偏差。
库通过 `M3Record::gain_deviations` 返回同一组诊断，编码结果仍可用于实解测量。例程另打印核心延迟 `D = 3392`、帧原点 `Δ = −2048`、参数窗起点 −736 和 MIME codecs，五路核心在 1–15 个对象时缺省为 `ac-4.02.01.01`。五路库入口为 `M3Encoder::new(config, objects)`。
`--dynamic-core` 改写 ADR-0009 M4-1 的动态五点核心，对应 `M3Config::downmix = AjocDownmix::Dynamic`，核心谱、dry 索引和上混 OAMD 不变。
`--core-channels 5|7|9|11` 直接指定全带动态核心路数。仅使用这个选项时写 SIMPLE，也可与 `--aspx` 合用。
Rust 调用按路数选择 `AjocEncoder::<7>::new(config, objects)` 等，并将 `config.downmix` 设为 `AjocDownmix::Dynamic`。
`M3Encoder` 保留五路入口。组轨使用 `write_dynamic_ajoc_mp4`，用 `AjocCoreLayout::new(n)` 指定同一布局。核心列序、等级和限制见 [ADR-0020](docs/decisions/0020-multichannel-ajoc-core.md)。
旧的 `--bands auto` 档位只覆盖五路。新增布局和评分需要用当前生成器重新生成本地码表。
`--estimate-quality` 额外回放候选，报告原始全带对象的最低、平均和逐对象预测信噪比，不计 LFE。静音项显示为 `silent`。[计算口径和 Rust 接口](docs/decisions/0022-ajoc-candidate-scoring.md)。
在动态布局下可用 `--adaptive-downmix` 启用 [ADR-0021 受限自适应分配](docs/decisions/0021-constrained-adaptive-routing.md)。同层有空闲列时，方向接近的同带对象可以借用相邻列改善分离。编码器报告启用的块数、对象块数以及最大预期位移与功率份额。Rust 调用使用 `AjocEncoder::<N>::with_routing(config, objects, AjocRouting::Adaptive)`，通过 `finish_with_routing` 取得片尾在内的统计。
`--aspx` 在动态核心上改用 M4-2 的最小 A-SPX，对应另设 `M3Config::aspx = true`：核心只编码交叉子带以下的谱线，子带 59–61 由包络重建。
动态核心的场景可另写一行 `lfe FILE.wav`，加入 ADR-0010 的一路独立 LFE，对应 `M3Config::lfe = true`。LFE 须为单声道 48 kHz、采样数与对象相同，按 ADR-0005 第 4 条预检，只传前 7 个比例因子带。
`--cbr KBPS` 在动态核心上按 ADR-0011 写恒定码率，对应 `M3Config::rate = RateControl::Constant(...)`，至多 1500 kbps。每帧补齐到目标码率分配的字节数，摘要给出比例因子偏移的范围、放粗的帧数和填充字节数，`M3Record::constant_rate` 逐帧记录偏移与填充。
核对 MP4 声明的码率与精度可用 `mediainfo --Details=1 文件.mp4` 查看 `ac4_bitrate_dsi`。[读取工具、起音与声道分配实测](docs/decisions/0011-dynamic-core-constant-bit-rate.md#读取工具起音与声道分配复测)

128 kbps 五路粉噪的一处 3981 Hz 能量损失已定位到左环绕量化。受控实验只细化两个块的左环绕，在原帧预算内将能量偏差从 −82.47 dB 收至 −0.36 dB。[共享声道与低码率频带复核](docs/decisions/0011-dynamic-core-constant-bit-rate.md#共享声道与低码率频带的复核)

场景路径前的选项可按任意顺序给出。按 ADR-0012 M7-1，`M3Config::parameters` 缺省使用 23 带稠密矩阵。`--bands N` 从表 78 选取带数。`--bands auto` 只用于 `--cbr`，对应 `AjocBandSelection::Automatic`：码率、核心配置、比例因子上限和参数写法与 ADR-0012 登记的档位逐项相同时取该档位的带数，其余取 23 带。`--sparse` 在省略零行节省的位数超过 5 个存在标志时使用稀疏矩阵。`--absent` 允许把本帧和上一帧 dry 行都为零的对象写作缺席。显式指定其中任一项时，摘要给出带数、启用的选项和实际 dry 码字总量，包括显式指定 23 带的基线；自动选带时另注明是否取到登记档位。`M3Record::bands` 给出实际写出的带数，`M3Record::dry_bits` 逐帧记录 dry 位数。
[M7-1 实现与自查](docs/decisions/0012-ajoc-parameter-side-rate.md#m7-1-实现与自查) · [自动选带验收与复跑](docs/verification/m7-auto-760baa8/README.md)
按 ADR-0012 M7-2，以下三项对应 `M3Config::dependency`（`FrameDependency`），同样只用于动态核心。`--iframe-interval N` 在第 0、1 帧请求起播入口，之后按帧号 N 的整数倍请求入口。上混 OAMD 需要前值时，请求顺延到能独立起播的第一帧。`--time-diff` 让依赖帧写 `ajoc_b_nodt = 0`，上一帧存在的对象逐行取频率差分与时间差分中较短者。`--oamd-reuse` 让两份 OAMD 复用同一对象上一有效块中相同的一组属性，轨迹不变时，每份 OAMD 最多连续五个依赖帧省去全部块。只设间隔会使依赖帧多写复用标志，宜与 `--oamd-reuse` 同用。摘要给出候选间隔和实际 I 帧数，`M3Record::iframes` 列出这些帧，MP4 按此写同步样本表。开启时间差分时摘要另报告 dry 码字总量，含各行的 `diff_type`。
[M7-2 实现与自查](docs/decisions/0012-ajoc-parameter-side-rate.md#m7-2-实现与自查)
按 ADR-0013 M8-1，`--coarse` 让动态核心的 dry 改用粗量化，对应 `AjocParameterCoding::quantization = AjocQuantization::Coarse`。所有对象、所有帧取表 29 的最近级，恰好等距时取较小者。带数、稀疏矩阵、对象缺席和跨帧写法仍可同时选用。已登记的自动选带档位都是细量化，`--bands auto` 与 `--coarse` 同用时因此取 23 带。摘要报告量化方式和 dry 码字总量。
[M8-1 实现与自查](docs/decisions/0013-ajoc-coarse-dry-quantization.md#m8-1-实现与自查)
按 ADR-0014 M8-2，`--two-points` 让动态核心的 dry 每帧写两个数据点，对应 `AjocParameterCoding::data_points = AjocDataPoints::Two`。两点分别从参数窗的时隙 0 和 16 起一步切换，各按所在的半窗估计。带数、量化方式、稀疏掩码和缺席标志两点共用：稀疏只省两点都为零的行，缺席要求两点都为零。依赖帧开启时间差分后，第二个数据点对本帧第一个数据点做时间差分；I 帧的第二个数据点只用频率差分。已登记的自动选带档位都是一个数据点，`--bands auto` 与 `--two-points` 同用时取 23 带。帧预算放不下两个数据点时照常报错。摘要报告数据点数和 dry 码字总量。
[M8-2 实现与自查](docs/decisions/0014-ajoc-two-dry-data-points.md#m8-2-实现与自查)
按 ADR-0015 M8-3，`--decorrelators N` 让动态核心写 N 路去相关器（1–3）和各对象的 wet 行，对应 `AjocParameterCoding::decorrelators`。只有与其他对象共用核心声道的对象写非零的 wet：编码器对 dry 未能恢复的对象间二阶矩做特征分解，每路去相关器补上一个分量；独占声道的对象 wet 为零。wet 与 dry 共用带数、量化方式、数据点、稀疏掩码、缺席标志和时间差分：稀疏矩阵也省略 wet 零行，缺席还要求 wet 全为零。已登记的自动选带档位都没有去相关器，`--bands auto` 与 `--decorrelators` 同用时取 23 带。帧预算放不下时照常报错。摘要报告去相关器个数和 dry、wet 码字总量，`M3Record::wet_bits` 逐帧记录 wet 位数。
[M8-3 实现与自查](docs/decisions/0015-ajoc-decorrelators-and-wet-matrix.md#m8-3-实现与自查)
按 ADR-0016 M8-4，`--reduce-bands` 让动态核心逐对象、逐帧改写较少的带数，对应 `AjocParameterCoding::reduce_bands`。对象的各行按表 28 展开到 64 个 QMF 子带后不变时，在表 78 不多于流的带数中取写出位数最少者，位数相同时取较少的带数，解码结果不变。是否写稀疏矩阵按所选带数的零行码长重算；两个数据点共用一个带数。带数与上一帧不同的对象在依赖帧只用频率差分。不能与 `--decorrelators` 同用。已登记的自动选带档位都不约简，`--bands auto` 与 `--reduce-bands` 同用时取 23 带。摘要报告约简的对象帧数和 dry 码字总量，`M3Record::reduced_objects` 逐帧记录以少于流的带数写出的对象数。
[M8-4 实现与自查](docs/decisions/0016-ajoc-per-object-band-reduction.md#m8-4-实现与自查)
按 ADR-0017 M8-5，`--smoothing N` 让动态核心的 dry 估计做时间平滑（N 为 1–15），对应 `AjocParameterCoding::smoothing`。各参数带的下混与对象二阶矩按每帧前值权重 N/(N + 1) 递归平均，两个数据点时每段取其平方根。从上一段参数窗的 QMF 历史到本段末尾有对象改变位置或增益时，整段只用本段；下混迹或某个对象的能量与前值相差超过 4 倍的参数带也只用本段。写去相关器时，wet 估计所用的二阶矩一并平滑。固定增益的独占锚点按增益取值，平滑不改变其行。路由判定和核心量化误差不平滑。已登记的自动选带档位都不平滑，`--bands auto` 与 `--smoothing` 同用时取 23 带。摘要报告平滑强度和沿用前值的带数，`M3Record::smoothed_bands` 逐帧记录。
[M8-5 实现与自查](docs/decisions/0017-ajoc-dry-moment-smoothing.md#m8-5-实现与自查)
按 ADR-0018 M8-6，动态核心至多上混 20 个对象，静态核心仍至多 15 个。16–20 个对象时，TOC 在 4 位的对象数之后另写 `variable_bits(3)` 扩展，多 4 位；dac4 的子流 DSI 写实际对象数。`md_compat` 缺省取表 55 中容得下本 presentation 的最低等级：1–15 个对象为 1，16、17 个为 3，18–20 个为 7。TOC、dac4 和 MIME codecs 写同一值。`--md-compat N` 对应 `M3Config::md_compat = MdCompat::Level(N)`，只用于动态核心，可指定不低于缺省值的 1、2、3 或 7，也可指定 Dolby 20.1 码流实测的 4。4 在 v1.3.1 中为保留值，只供实解对照。已登记的自动选带档位都在 1–15 个对象上验收，16–20 个对象时 `--bands auto` 取 23 带。摘要按写出的值报告 codecs，`M3Record::md_compat` 记录该值。18–20 个对象时例程会向标准错误输出提示上述 DRP 播放限制。
[M8-6 实现与自查](docs/decisions/0018-ajoc-twenty-objects-and-md-compat.md#m8-6-实现与自查)
按 ADR-0019 M8-7，`--refine-with-fill` 让动态核心的恒定码率在统一偏移之后用帧尾填充逐路细化，对应 `M3Config::allocation = CoreAllocation::RefineWithFill`，只能与 `--cbr` 同用。统一偏移 Δ 大于 0 且帧未写满预算时，对五路按细化一步减少的谱域平方误差占本路能量的比例从大到小排序，逐路尝试 Δ − 1：在已接受的细化之上重算 dry，写去相关器时连同 wet，实写整帧后不超过预算才接受。每路至多细化一步，跨帧状态在选定的帧写出后才更新。不开启时输出不变。已登记的自动选带档位都用统一偏移，`--bands auto` 与 `--refine-with-fill` 同用时取 23 带。摘要另报告细化的帧数和声道次数。`ConstantRateFrame::refined_channels` 逐帧记录细化的声道，`fill_bytes` 为细化后的填充。
[M8-7 实现与自查](docs/decisions/0019-constant-rate-fill-refinement.md#m8-7-实现与自查)

分段或剪辑可用 `M3Record::iframe_bounds(sample)` 按原始节目采样取前后实际 I 帧。恰好命中时两者相同，末个入口之后只有前一个。逐采样剪辑所需的预卷随解码器和核心而变。[DASH 分段与编辑点实测](docs/decisions/0012-ajoc-parameter-side-rate.md#分段和编辑点)

```bash
MACINENCODE_SPEC_TABLES="$PWD/target/spec-tables" cargo run --locked --release --features spec-tables,ajoc-tables --example m3_encode -- [--dynamic-core|--aspx] [--core-channels 5|7|9|11] [--adaptive-downmix] [--estimate-quality] [--cbr KBPS] [--refine-with-fill] [--bands N|auto] [--sparse] [--absent] [--coarse] [--two-points] [--decorrelators N] [--reduce-bands] [--smoothing N] [--iframe-interval N] [--time-diff] [--oamd-reuse] [--md-compat N] SCENE.txt OUT_DIR [SCALE_FACTOR]
```

M1 音频验收使用块自适应的 `--adaptive 160` 和 `--adaptive 136`，库入口为 `M1Encoder::new_block_adaptive(config)`。实测包含相近码率的固定量化对照。
[ADR-0003 块自适应比例因子试验](docs/decisions/0003-minimal-encoding-subset.md#块自适应比例因子试验)

局部细化用 `--refine 136` 或 `--refine 160`，库入口为 `M1Encoder::new_locally_refined(config)`。
流式输入最多等待四个后续长块，结束时调用 `finish()` 取出尾帧。块自适应两档在第二组噪声脉冲上均有超限
（Dolby Reference Player 有 2 帧，Librempeg 有 1 帧）。局部细化消除了这些超限，码率增加 0.35%。
采样 2047 起音时，未量化输入通过 Librempeg 原生 QMF 已测得 +54.19 dB 的帧内最高频带误差，细化实解为 +55.91 dB。
在另行复核的 11 个脉冲输入中，两档细化各有 6 个同时通过两台解码器的 QMF 对照门限。
[ADR-0003 扩展瞬态复核](docs/decisions/0003-minimal-encoding-subset.md#扩展瞬态复核)

音频验收（ADR-0003 第 12 条）的测试信号和比较例程不依赖码表。以下命令在已有目录 `OUT_DIR` 下写出 11 个 48 kHz
单声道 32 位浮点 WAV，已存在的文件不会被覆盖。各平台写出的文件逐字节相同。

```bash
cargo run --locked --release --example m1_signals -- OUT_DIR
```

比较例程可读取 RIFF 或 RF64 WAV。输入采样 `t` 乘以 `GAIN`（缺省为 1），对应解码输出第 `CHANNEL` 个声道
（从 0 起算）的采样 `OFFSET + t`。按下表使用实测偏移。

| 解码器和封装 | 解码输出 | OFFSET | CHANNEL | 比较选项 |
| --- | --- | ---: | ---: | --- |
| Dolby Reference Player，MP4 按编辑列表呈现 | 5.1 PCM16，中置 | 0 | 2 | `--band-limit 18000` |
| Dolby Reference Player，未裁剪同步帧 | 5.1 PCM16，中置 | 3392 | 2 | `--band-limit 18000` |
| Librempeg，未裁剪同步帧 | 原生单声道 float32 WAV | 2625 | 0 | `--pcm16-metrics` |

例程报告全带 SNR、1/3 倍频程能量误差和无 FFT 频点的频带。`--band-limit HZ` 另报告该频率以下的波形 SNR，
并只统计上边界不超过该频率的频带误差。`--pcm16-metrics` 在浮点原样上检查全声道数字静音，再按 16 位 PCM
精度计算音质指标。静音窗口中任一非零采样都会使比较失败。

```bash
cargo run --locked --release --example m1_compare -- [--band-limit HZ] [--pcm16-metrics] INPUT.wav DECODED.wav OFFSET CHANNEL [GAIN]
```

采样对齐、解码命令和信噪比门限见 [ADR-0003 音频验收方法](docs/decisions/0003-minimal-encoding-subset.md#m1-音频验收方法)。

以下命令将全零谱结构验收样本写入已有目录 `OUT_DIR`。遇到同名文件或写入错误时，例程保留原文件，并清理本次新建的输出。

```bash
cargo run --locked --example m1_silent -- OUT_DIR [FRAMES] [DELAY]
```

例程写出 `m1_silent.ac4`（同步帧）和 `m1_silent.mp4`，两者用同一组原始帧。`FRAMES` 可取 1 到 2,097,151，缺省为 12。
`DELAY` 缺省为 0，须在有符号 32 位非负整数范围内，且小于 `FRAMES × 2048`。
MP4 的编辑列表呈现 `[DELAY, FRAMES × 2048)`。12 帧时同步帧文件与 ADR-0003 互操作记录的正例逐字节相同。
全零谱样本只检验结构，不检验编码延迟和音频质量。

## 目录

- `crates/macinencode-ac4-core/`：编码核心 crate，含 bit writer、CRC、M1、M2、声道式 5.1 与 M3 帧语法、OAMD、对象元数据排块、两种封装、
  长帧 MDCT，以及依赖码表的 ASF 谱编码和 M1、M2、5.1 编码器（`spec-tables` feature）、A-JOC 参数编码（`ajoc-tables`）和
  M3 编码器（两者同时开启）；`examples/` 下是写出结构验收样本、编码 WAV、对象场景和六声道 WAV、生成音频验收信号和比较解码输出的例程。
- `tools/gen_spec_tables.py`：从本地规范文件生成码表。
- `tools/check_m2_presentation_index.py`：用 pymediainfo 复跑 ADR-0004 的单对象首帧索引变异。
- `tools/check_m3_levels.py` 用 Dolby Reference Player 复测 M3 的锚点、同带强弱对象和固定增益诊断。
- `tools/check_m4_aspx.py` 用 ICLForge、Dolby Reference Player 和独立 QMF 核对 M4-2 的目标带能量、包络索引、脉冲位置与随机访问。
- `tools/check_m2_short_timing.py`：用 Dolby Reference Player 复测 ADR-0004 的 2049 采样单对象脉冲。
- `tools/check_ajoc_huffman.py`：复跑 ADR-0007 的 A-JOC Huffman 独立原型，含 ADR-0012 至 ADR-0016 的整段 `ajoc()` 用例。`--dependent-vectors`、`--coarse-vectors`、`--two-point-vectors`、`--wet-vectors` 和 `--reduced-vectors` 为本地实解导出依赖帧、粗量化、两个数据点、wet 行与逐对象带数的位串。
- `tools/check_ajoc_dry_quantization.py` 从原始对象位置、增益和正则化参数预测独占频带的 dry 索引与电平，`check` 子命令核对读回值和实测值，`gains` 子命令扫描中置对象的 65 个整数增益。`--coarse` 改用表 29 的粗量化级。 [15 对象电平对照](docs/decisions/0008-restricted-ajoc-subset.md#15-对象码流的单行电平对照)
- `docs/decisions/`：项目边界与后续架构决策。
- `docs/verification/`：ADR 引用的复测记录，含输入参数、解码结果和文件 SHA-256。
- `.github/workflows/`：格式、Clippy 和测试入口。

## 参考与许可

规范基线为 ETSI TS 103 190-1 V1.4.1 与 TS 103 190-2 V1.3.1：
[Part 1](https://www.etsi.org/deliver/etsi_ts/103100_103199/10319001/01.04.01_60/ts_10319001v010401p.pdf)、
[Part 2](https://www.etsi.org/deliver/etsi_ts/103100_103199/10319002/01.03.01_60/ts_10319002v010301p.pdf)。
规范约束、工程选择和感知优化必须分别标明依据。

源码采用 [MIT License](LICENSE)。本项目是独立实现，与 Dolby Laboratories 无隶属、赞助或认可关系；
不作 Dolby 产品认证或合规声明。规范正文、规范派生数据、专有工具和客户媒体不纳入仓库。
