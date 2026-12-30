# 实施路线图

路线图按“每阶段都能独立验证”组织。本文汇总各里程碑的范围、结果和未决项，详细依据与逐项读数见所引 ADR 和[验收记录](VERIFICATION.md#记录索引)。

“已验收”指通过对应 ADR 限定的条件。多数 ADR 的状态仍为 Proposed，表示取舍可能随后续证据调整。

文中 DRP 指 Dolby Reference Player 4.3.0.19350，跨平台指 macOS arm64 与 Linux x86_64。

## 当前状态

截至 2026-12，M1–M9 已按各自限定的条件完成验收或实解核对。主线能把 1–20 个全带对象加可选 LFE 编成 5、7、9 或 11 路动态核心的 A-JOC 码流，支持固定量化和至多 1500 kbps 的恒定码率。

尚未安排的方向见[未决项与后续方向](#未决项与后续方向)。

| 里程碑 | 状态 | 决策 | 主要记录 |
| --- | --- | --- | --- |
| [M1 单声道](#m1-单声道) | ✅ | [ADR-0003](decisions/0003-minimal-encoding-subset.md) | [复核](verification/m1-followup-0d46b9b/README.md) |
| [M2 直接编码对象](#m2-直接编码对象) | ✅ 受限 | [ADR-0004](decisions/0004-direct-object-subset.md) | [复核](verification/m2-followup-52e031c/README.md) |
| [声道式 5.1](#声道式-51) | ✅ 受限 | [ADR-0005](decisions/0005-5x-channel-element-subset.md)、[0006](decisions/0006-mp4-channel-signaling.md) | [复核](verification/five-one-followup-52e031c/README.md) |
| [M3 静态核心 A-JOC](#m3-静态核心-a-joc) | ✅ 受限 | [ADR-0007](decisions/0007-ajoc-parameter-codebooks.md)、[0008](decisions/0008-restricted-ajoc-subset.md) | [复核](verification/m3-followup-52e031c/README.md) |
| [M4 动态核心与 A-SPX](#m4-动态核心与-a-spx) | ✅ 受限 | [ADR-0009](decisions/0009-mainstream-ajoc-route.md) | [M4-1](verification/m4-1-b599520.json)、[M4-2](verification/m4-2-c7d5331.json) |
| [M5 独立 LFE](#m5-独立-lfe) | ✅ | [ADR-0010](decisions/0010-dynamic-core-lfe.md) | [路由与起播](verification/m5-routing-52e031c/README.md) |
| [M6 恒定码率](#m6-恒定码率) | ✅ | [ADR-0011](decisions/0011-dynamic-core-constant-bit-rate.md) | [验收](verification/m6-acceptance-863bd0f/README.md) |
| [M7 参数侧码率](#m7-参数侧码率) | ✅ | [ADR-0012](decisions/0012-ajoc-parameter-side-rate.md) | [M7-1](verification/m7-1-b07e7f2/README.md)、[M7-2](verification/m7-2-acceptance-26df4ba/README.md) |
| [M8 参数工具与 20 对象](#m8-参数工具与-20-对象) | ✅ 有播放限制 | [ADR-0013](decisions/0013-ajoc-coarse-dry-quantization.md) 至 [0019](decisions/0019-constant-rate-fill-refinement.md) | [验收](verification/m8-acceptance-ee91e76/README.md) |
| [M9 多路核心与整片选择](#m9-多路核心与整片选择) | ✅ 有播放限制 | [ADR-0020](decisions/0020-multichannel-ajoc-core.md) 至 [0024](decisions/0024-ajoc-playback-targets.md) | [验收](verification/m9/README.md) |

## 已知限制

### 音质

- **低码率失真明显。** M9 验收的全部入选方案中，最差单对象 SNR 为 0.479 dB，出现在 15 个对象、128 kbps、七路原配置。自动选路只保证不低于参照，不保证绝对质量。
- **预算不足时编码失败。** 受测的 18、20 个对象场景在 128 kbps 下即使开启调参也超出预算。192 kbps 下须开启调参。
- **少带数会串扰。** 7 个参数带时，同一平面上密集的对象会互相泄漏，增加核心路数未能消除。改为 23 带后，受测场景的泄漏低于 −60 dB。
- **瞬态。** 单声道的扩展瞬态用例仍有频带误差超限，主要是帧末起音和快衰减脉冲。
- **LFE。** 靠近 300 Hz 的输入在节目首尾帧失真较大，极短节目还会有中段电平损失。
- **指标不等于听感。** 量化、选路和验收使用信号域指标，没有心理声学模型，也没有受控听音实验。

### 播放兼容性

- **等级 7 在 DRP 上静音。** 十一路核心和 18–20 个对象按规范须写 `md_compat = 7`，DRP 的 5.1 输出在常规、显式核心和显式对象三种模式下都静音。
- **等级 4 是保留值。** 它在 DRP 常规模式静音，显式核心和对象模式有声，只供手动实验。
- **DRP 显式对象模式。** 短片可能整体静音，非 32 整倍数的片长会损失末尾采样，直接起播也有偏差。
- **定位起播需要预卷。** 随机访问入口带有绝对元数据，要得到与连续解码一致的 PCM，解码器还须保留音频预卷。

### 输入

- 只支持 48 kHz、每帧 2048 个采样。
- 位置只接受跳变。增益渐变须选定步数约定，`m3_encode` 只接受 `ramps r+1`。
- 不支持对象尺寸和非零 diffuse。bed 须由上游转成对象。
- 每帧的音频与元数据子流合计最多 8192 字节，来自参考播放器实测。

## 里程碑记录

### M1 单声道

把 48 kHz 单声道 PCM 编成 ASF 长帧码流，写出同步帧和 MP4。

- 结构、时间、音频和确定性四层验收均已通过。块自适应上限 160 和 136 下，11 个标准信号在 DRP 与 Librempeg 上都达到门限。
- 实测未裁剪延迟为 3392 个采样，由已知环节逐项解释。
- 未解决：扩展瞬态用例仍有频带误差超限。[扩展瞬态复核](decisions/0003-minimal-encoding-subset.md#扩展瞬态复核)

### M2 直接编码对象

把 1–2 个对象连同 OAMD 直接编码，不经 A-JOC。

- 九个场景通过结构检查，前角坐标已核对。固定正前对象的 11 个标准信号在 DRP 常规模式与 ICLForge 上通过两档音频门限，82 个用例跨平台逐字节相同。
- 增益渐变须按编码时选择的步数约定解释。`ramps r+1` 的六个用例按 `R + 1` 回放后与输入逐采样吻合，`ramps r` 已在 ICLForge 上验证。
- 随机访问已核对入口的绝对元数据和指定区间的 PCM。
- 未解决：DRP 显式对象模式播放短片有首尾偏差。前置一帧已编码静音再裁剪，可得到与常规模式相同的 PCM。[短片导出与随机访问复核](decisions/0004-direct-object-subset.md#短片导出与随机访问复核)

### 声道式 5.1

把六声道 PCM 编成 `5_X_channel_element`，作为 M3 的前置子集。

- 上限 136 和 160 下，五个全带声道在 DRP 和 Librempeg 上各通过 110/110 项音频检查，246 份输出跨平台逐字节相同。
- LFE 的 60、100、200 Hz 和带限噪声通过。300 Hz 整周期输入与原始 PCM 比较时，首尾帧 SNR 低于 20 dB，不量化的 28 线截断也是如此。
- 按 ADR-0010 提议的 28 线带限参照复测，五种 LFE 输入在两台解码器上都通过。
- 未解决：80 和 160 个采样的 300 Hz 余弦虽能编码，中间一半的 RMS 仍低约 12.5 和 4.5 dB。[LFE 边界与短片复测](decisions/0005-5x-channel-element-subset.md#lfe-边界与短片复测)

### M3 静态核心 A-JOC

把 1–15 个动态对象下混到静态 5.0 核心，用 A-JOC 参数恢复。保留作回归基线。

- 五个锚点、路由分离的四组同带弱对象、7 和 15 个对象的身份均已实解核对。
- 106 次成对编码跨平台逐字节相同，按输出去重后为 102 组。
- 固定中置的 65 个整数增益中，15 档在 DRP 达到 ±0.10 dB，与细量化预测一致。
- 共享环绕用例在上限 160 的核心差分中已有约 70° 相位偏差。两台解码器的参数切换相差一个时隙。[静态核心遗留问题复核](decisions/0008-restricted-ajoc-subset.md#静态核心遗留问题复核)

### M4 动态核心与 A-SPX

改用实际 A-JOC 码流常见的写法。核对过的 12 份 Dolby 样本都使用动态下混和长帧 A-SPX。

- **M4-1 五点动态下混。** 测试逐字节复现 20 条历史 SIMPLE 码流，8 条由公开写帧器直接写出，12 条由测试辅助函数构造。五锚点、同带双对象和 15 对象跳变场景在两台解码器上都与静态核心逐采样一致。
- **M4-2 最小长帧 A-SPX。** 复现 6 条历史对照，4 条由公开写帧器写出。五组中置对象探针的目标带能量偏差都在 0.68 dB 以内。
- 未解决：共享核心列的多对象高频输出和交叉频率以下的完整波形仍待复测。

### M5 独立 LFE

动态核心加一路独立 LFE，在两份 OAMD 中都是对象 0。

- 加入 LFE 后，DRP 两种渲染模式和 ICLForge 的全带输出在验收窗口内逐采样不变。
- 五种 LFE 输入的 20 个编码组合通过音质验收，最低帧 SNR 为 27.29 dB。DRP 的 8 组 trim 对照逐采样相同。
- 38 个正例跨平台逐字节相同，1660 个入口通过独立语法读回。
- 未解决：DRP 显式对象模式从原始同步帧直接起播时有全带泄漏。非 5.1 输出中 LFE 的去向由渲染器决定。

### M6 恒定码率

逐帧分配固定字节数，对核心比例因子统一加最小可行偏移，再用 `fill_area` 补齐。

- 42 条完整码流和一个截片首帧通过 DRP 两种模式与 ICLForge 解码，并跨平台逐字节相同。2294 帧和 2278 个入口通过独立读回。
- 13 条带 LFE 的码流在节目窗口内与固定量化逐采样相同。
- 五路粉噪在 1500 kbps 的整体 SNR 均高于 768 kbps，128 kbps 的全带 SNR 约为 5 dB。

### M7 参数侧码率

减少 A-JOC 参数和元数据占用的字节。

- **M7-1 参数带数、稀疏矩阵和对象缺席。** 269 条码流跨平台逐字节相同，11,114 个入口通过冷启对照。15 个粉噪对象在 128 kbps、无 LFE 时，最差对象 SNR 从 23 带的 1.251 dB 升到 7 带的 1.440 dB。
- **自动选带。** `--bands auto` 登记了七个 7 带档位，只覆盖五路核心的特定 128、192 kbps 配置，其余取 23 带。[档位表](decisions/0012-ajoc-parameter-side-rate.md#cbr-自动选带)
- **M7-2 入口间隔、时间差分和 OAMD 复用。** 272 组配置跨平台逐字节相同，10,788 帧和 1,381 个入口经独立核对。其中 1,000 个恒定码率入口与同核心绝对参数对照的冷启 PCM 逐样本相同。

### M8 参数工具与 20 对象

验收基线 `ee91e76`。317 组配置中，292 组跨平台逐字节相同，25 组在同一帧按预算拒绝。16,478 帧和 5,604 个入口通过独立读回。所有新写法缺省关闭。

| 子阶段 | 内容 | 结论与代价 |
| --- | --- | --- |
| [M8-1](decisions/0013-ajoc-coarse-dry-quantization.md) | dry 粗量化 | dry 减少约三分之一。实测电平与预测相差 0.10 dB 以内，但达到 ±0.10 dB 的整数增益从 15 档减到 10 档 |
| [M8-2](decisions/0014-ajoc-two-dry-data-points.md) | 每帧两个数据点 | 提高时间分辨率，15 个粉噪对象的 dry 增至 2.16–2.43 倍。128 kbps、23 带放不下 |
| [M8-3](decisions/0015-ajoc-decorrelators-and-wet-matrix.md) | 去相关器与 wet 矩阵 | 辨认出 D0、D2、D1 三路滤波器。改善能量与相关性，不保证提高波形 SNR |
| [M8-4](decisions/0016-ajoc-per-object-band-reduction.md) | 逐对象带数约简 | 27 组固定量化对照的 PCM 完全相同。逐带变化的内容几乎不受益 |
| [M8-5](decisions/0017-ajoc-dry-moment-smoothing.md) | dry 估计平滑 | 减少参数起伏和字节，也可能降低对象 SNR |
| [M8-6](decisions/0018-ajoc-twenty-objects-and-md-compat.md) | 至多 20 个对象 | 23 带身份核对通过。18–20 个对象须写等级 7，DRP 静音 |
| [M8-7](decisions/0019-constant-rate-fill-refinement.md) | 帧内余量细化 | 15 个粉噪对象、128 kbps、23 带下，每帧填充从 23.2 降到 5.8 字节 |

### M9 多路核心与整片选择

验收基线 `161405b`。240 组整片请求中，182 组写出两种封装，58 组按预算拒绝。720 个重放候选中 511 个成功，9,198 个入口经独立核对。M8 的 317 组历史调用结果不变。

- **多路核心。** 支持 5、7、9、11 路和 1–20 个对象，可选 LFE 与 A-SPX。[ADR-0020](decisions/0020-multichannel-ajoc-core.md)
- **自适应分配。** 方向接近的同带对象可借用同层空闲列。34 对对照中，30 对非静音对照有 26 对的最低与平均 SNR 都提高，其余 4 对因预算较小保留原分配。[ADR-0021](decisions/0021-constrained-adaptive-routing.md)
- **内置评分。** 与 ICLForge 实解的逐对象 SNR 最大相差不到 0.000001 dB。运行时不依赖外部解码器。[ADR-0022](decisions/0022-ajoc-candidate-scoring.md)
- **选路与调参。** 33 个成功的最高质量请求都达到合格候选中的最佳实测平均 SNR。均衡模式有 5 个请求与最佳存在差距，最大约 0.757 dB。[ADR-0023](decisions/0023-program-selection.md)
- **播放约束。** 可按五个已实测目标排除不能出声的配置。[ADR-0024](decisions/0024-ajoc-playback-targets.md)

逐组结果见 [results.csv](verification/m9/results.csv)。

## 未决项与后续方向

以下只列出尚无结论的问题，不代表已排期。

| 方向 | 现状 |
| --- | --- |
| 20 个对象的可播等级 | 规范等级 7 在 DRP 静音，Dolby 的 20.1 码流写保留值 4。[ADR-0009](decisions/0009-mainstream-ajoc-route.md#未决问题) |
| 位置渐变、尺寸和 bed | 渲染验收与可保真的表示方式待定。[ADR-0004](decisions/0004-direct-object-subset.md#未决问题) |
| 瞬态质量 | 能否在可接受码率下稳定达标仍待验证。[ADR-0003](decisions/0003-minimal-encoding-subset.md#未决问题) |
| LFE 边界帧口径 | 提议改用 28 线带限参照。[ADR-0005](decisions/0005-5x-channel-element-subset.md#未决问题) |
| A-SPX 扩展验收 | 共享核心列的多对象高频输出待复测。[ADR-0009](decisions/0009-mainstream-ajoc-route.md#未决问题) |
| 参数插值时序 | 两台解码器相差一个时隙，其他起点与长度组合待对照。[ADR-0008](decisions/0008-restricted-ajoc-subset.md#未决问题) |
| 感知优化 | 量化和选路尚无听觉模型 |

对象聚类由 [MacinCluster Audio Core](https://github.com/SakuzyPeng/MacinCluster-Audio-Core) 独立研究，命令行程序的 [ADM 入口](decisions/0025-adm-input.md) 已接入该库。
