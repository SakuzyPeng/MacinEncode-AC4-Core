# 架构设计

本文说明编码器的边界、模块职责、时间模型和跨模块约定。各子集的语法依据与取舍见 [ADR](decisions/)，进度见[路线图](ROADMAP.md)。

## 1. 边界

编码器接收 48 kHz PCM、对象元数据和整数采样时间线，输出 `raw_ac4_frame` 及两种封装。

```text
macinencode 命令行：MacinFormat 读 ADM → MacinCluster 处理床和对象预算 → 坐标与增益映射
        │  PCM + ObjectMetadata（整数采样）
        ▼
macinencode-ac4-core：下混、参数估计、谱编码、码率分配、OAMD、帧与封装
        │  .ac4 / .mp4
        ▼
下游：播放器、独立解码器、渲染器
```

| 编码核心负责 | 编码核心之外 |
| --- | --- |
| 核心下混与声像分配 | 对象聚类和预算外场景的合并 |
| ASF 谱编码、A-SPX、A-JOC 参数估计 | 母版格式解析（ADM BWF、DAMF） |
| OAMD 排块和表达能力检查 | ADM 轨迹到跳变的离散化由 CLI 完成 |
| 恒定码率分配 | 响度测量与管理 |
| 同步帧与非分片单轨 MP4 | 最终渲染、分片 MP4、产品认证 |

命令行程序支持直接输入 ADM 母带，也可接收 WAV 或文本场景。只有 ADM 路径调用上游库，详见 [ADR-0025](decisions/0025-adm-input.md)。

与 MacinDecode-AC4-Core 没有源码、Git 路径或 crate 依赖，也不沿用它的借用视图作为输入类型。共享 DSP 须先有实际复用证据，再单独决策。[ADR-0001](decisions/0001-independent-encoder-boundary.md)

## 2. 仓库结构

```text
crates/macinencode-ac4-core/   编码核心
crates/macinencode-ac4-cli/    macinencode 可执行程序
  src/adm.rs                   ADM 读取、聚类规划、元数据与 PCM 适配
  src/ajoc.rs                  ADM 和文本场景共用的 A-JOC 编码与选路
  tests/adm.rs                 母带到单文件的命令行测试
  examples/                    验收辅助例程
tools/                         码表生成器和独立对照脚本
spec/MANIFEST.json             规范文件的来源、字节数与 SHA-256
docs/decisions/                ADR
docs/verification/             验收记录、机器可读结果和复跑脚本
```

核心库仅依赖 `libm`。CLI 编入 `macin-atmos` 和两个 MacinCluster crate，版本与提交由 Cargo 锁定。`unsafe` 在工作区级别禁用。

## 3. 模块

| 层 | 模块 | 职责 | feature |
| --- | --- | --- | --- |
| 位与校验 | `bits`、`crc` | 有字节上限的 bit writer、`variable_bits()`、16 位 CRC | — |
| 帧语法 | `frame`、`oamd` | TOC、presentation、子流组、音频子流和 OAMD 的写侧，核心布局与 `md_compat` | — |
| 封装 | `syncframe`、`mp4`、`rate` | 同步帧、MP4 与 `dac4`、编辑列表、恒定码率的逐帧字节数 | — |
| 时间与元数据 | `scene` | 输入时间线，以及事件到每帧更新块的排布 | — |
| 播放约束 | `playback` | 已实测播放目标的静态查表 | — |
| 变换 | `mdct` | 长帧 MDCT 与 KBD 窗 | — |
| 谱编码 | `asf`、`refinement`、`lfe` | 量化、Huffman 编码、局部细化、LFE 预检 | S |
| 编码器 | `encoder`、`object_encoder`、`five_one_encoder` | 单声道、直接编码对象、声道式 5.1 | S |
| A-JOC 语法 | `ajoc`、`aspx` | A-JOC 参数与 A-SPX 数据的编码 | A |
| A-JOC 估计 | `qmf`、`downmix`、`dry_matrix`、`wet_matrix`、`aspx_estimate` | QMF 分析、声像下混、dry 与 wet 矩阵、包络估计 | S + A |
| A-JOC 编码器 | `ajoc_encoder` | 对象编码、码率分配、自适应分配、内置评分 | S + A |
| 整片选择 | `program` | 多遍读取、选路与调参 | S + A |
| 错误 | `error` | 结构化错误 | — |

S 为 `spec-tables`，A 为 `ajoc-tables`。两项 feature 编入本地生成的规范码表，缺省都关闭。生成方法见[开发指南](DEVELOPMENT.md#规范码表)。

编码器都是流式接口：`push` 送入任意长度的 PCM 片段并返回已完成的帧，`finish` 补零排空并返回编码记录。任一调用出错后应丢弃该编码器，此前返回的帧仍然有效。

## 4. A-JOC 编码流程

每帧 2048 个采样，处理次序如下：

1. **下混。** 按 TS 103 448 的点声源声像把对象分配到核心列。开启自适应分配时，同层空闲列可以承接一小部分信号。
2. **核心分析。** 对各路核心做长帧 MDCT，按谱峰值选块自适应比例因子。
3. **参数估计。** 在 QMF 域求对象与核心的二阶矩，解出 dry 矩阵。需要时再估计 wet 矩阵和 A-SPX 包络。
4. **码率分配。** 恒定码率下统一增大比例因子，按实际量化谱重算参数并写出整帧，取放得下的最小偏移。余量可以用来逐路细化，剩余部分由 `fill_area` 补齐。
5. **元数据。** 把输入事件排成更新块，分别写核心 OAMD 和上混 OAMD，并决定本帧能否作为随机访问入口。
6. **写帧。** 组合 TOC、presentation 和各子流，检查子流与整帧上限。

动态核心整片只使用一种布局。核心路数、对象数和参数带数是三个独立维度。四种布局的列序、坐标和元素次序见 [ADR-0020](decisions/0020-multichannel-ajoc-core.md)。

整片选择在上述流程之外运行：每个候选都从采样 0 独立编码到尾帧，由内置回放估计逐对象 SNR，选定后再完整重编一次，并核对帧摘要。[ADR-0022](decisions/0022-ajoc-candidate-scoring.md) · [ADR-0023](decisions/0023-program-selection.md)

## 5. 时间模型

整数采样是唯一的时间坐标，不以浮点秒作为内部基准。[ADR-0002](decisions/0002-input-timeline-and-capability-profile.md)

| 量 | 值 | 含义 |
| --- | ---: | --- |
| 帧长 | 2048 | `frame_rate_index = 13`，23.4375 fps |
| 首个分析窗起点 | −2048 | 第 i 帧长块覆盖 `[(i − 1) × 2048, (i + 1) × 2048)` |
| OAMD 帧原点 Δ | −2048 | 事件到帧内更新位置的映射 |
| A-JOC 参数窗起点 | −736 | 第 k 帧参数窗为 `[k × 2048 − 736, (k + 1) × 2048 − 736)` |
| 延迟 D | 3392 | DRP 未裁剪输出中，输入采样 `t` 位于 `t + D` |

`D` 由 MDCT 重叠 2048、帧对齐 352、QMF 分析与合成 577、六个 QMF 时隙 384 和播放器输出的附加延迟 31 个采样组成。前四项合计 3361，是 ICLForge 对象输出和内置评分的对齐值。

三种时间要分开看：

- **输入时间**：PCM 和事件的采样位置。
- **编解码器时间**：帧、更新块和参数窗，含编码延迟。
- **容器时间**：MP4 编辑列表呈现的 `[D, D + N)`。同步帧没有这一层。

一帧内每份 OAMD 至多 7 个更新块，同一块的所有对象共享更新时刻和过渡时长。无法无损排入的事件组合会被拒绝。

## 6. 确定性

相同输入和配置须产生逐位相同的码流，不受平台和切分方式影响：

- 超越函数使用锁定版本的 `libm`，不调用平台数学库。
- 结果不依赖哈希表遍历顺序、并行归约顺序或 PCM 切分。
- 输出由逐帧字节比较和 SHA-256 回归固定，正式验收比较 macOS arm64 与 Linux x86_64。

## 7. 错误处理

- 长度、位宽、索引和算术溢出都要检查，返回 `error::Error`，不静默截断。
- 元数据错误包含对象序号、采样位置和原因。预算错误包含帧号、所需字节数和预算。
- 编码器不会为了成功而减少对象、改动时刻或更换等级。
- 命令行程序在全部编码成功后才创建输出文件，不覆盖已有文件，写入失败时清理本次创建的文件。

## 8. 规范与工程选择

引用格式为 `TS103190-1:v1.4.1:<clause>`、`TS103190-2:v1.3.1:<clause>` 和 `TS103448:v1.1.1:<clause>`。

规范只规定码流语法和解码过程，下混策略、参数估计、码率分配、候选表和评分都是本项目的工程选择，在 ADR 中单独标明。L3、L4 预算是产品配置，也不等同于 `md_compat` 的规范约束。
