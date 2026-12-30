# MacinEncode-AC4-Core

[English](README.en.md) | 中文

实验性 AC-4 对象音频编码核心 · Rust 2024 · MSRV 1.98 · `unsafe` 禁用

## 这是什么

AC-4 是 Dolby 的下一代音频编解码器，支持基于对象的沉浸式音频。MacinEncode-AC4-Core 把 48 kHz PCM 和对象元数据编成 AC-4 码流，写出同步帧（`.ac4`）和 MP4 两种封装，目标是能被独立的参考解码器正确读取和重建。

主线是 A-JOC 对象编码：1–20 个全带对象加一路可选 LFE，下混到 5、7、9 或 11 路动态核心，由解码端恢复各个对象。

> 这是研究项目。它只实现 AC-4 的受限子集，公共 API 不作稳定性承诺，也不是经过认证的编码器。低码率下可能有明显的量化损失，用于播放前请先看[已知限制](#已知限制)。

命令行工具 `macinencode` 直接读取 ADM BWF，在需要时调用 MacinCluster 聚类。编码核心保持独立。响度管理、最终渲染和 Dolby 产品认证在项目范围之外。

本项目是独立的开源实现，与 Dolby Laboratories 不存在隶属、赞助或认可关系。Dolby、Dolby Atmos 与 AC-4 是其各自权利人的商标，文中名称仅用于兼容性说明。

## 特性

- **A-JOC 对象编码**：1–20 个全带对象，5、7、9、11 路动态核心，SIMPLE 或最小 A-SPX，可选独立 LFE
- **码率控制**：固定量化，或至多 1500 kbps 的恒定码率，可用帧内余量细化核心量化
- **参数侧工具**：参数带数、稀疏矩阵、对象缺席、粗量化、双数据点、去相关器、带数约简、时间平滑、时间差分和 OAMD 复用
- **整片选路与调参**：按内置评分为整片选择核心路数和参数，运行时不依赖外部解码器
- **播放目标检查**：按已实测的播放器记录排除不能出声的配置
- **其他子集**：单声道、1–2 个直接编码对象、声道式 5.1、静态 5.0 核心的 A-JOC
- **两种封装**：带 CRC 的 `ac4_syncframe`，以及含 `dac4`、编辑列表和同步样本表的非分片 MP4
- **逐位确定**：相同输入和配置的输出不随 PCM 切分方式改变，已在 macOS arm64 与 Linux x86_64 上核对
- **明确拒绝**：无法表达的元数据、超预算的帧和不兼容的参数返回结构化错误，程序不写出部分文件
- **规范可追踪**：规范派生逻辑引用 `TS103190-1:v1.4.1:<clause>` 或 Part 2、TS 103 448 的对应条款

## 快速开始

在 [Build](https://github.com/SakuzyPeng/MacinEncode-AC4-Core/actions/workflows/build.yml) 的成功运行中下载适合本机的构建包。macOS、Windows 和 Linux 各有 arm64 和 x86_64 两版。解压后可直接使用 `macinencode`，见[命令指南](docs/CLI_USAGE.md#准备)。

### 直接编码 ADM 母带

```sh
macinencode master.adm.wav --level 4 --bitrate 1500 -o output.m4a
```

输入为 48 kHz Atmos ADM BWF。L3 和 L4 分别允许 15 和 20 个全带对象。有声的全带床声道计入预算，超出时自动聚类，有声 LFE 独立保留。输出扩展名决定封装，改用 `.ac4` 可得到同步帧。

预算与 `md_compat` 分开设置。18–20 个对象或十一路核心按标准写 7，Dolby Reference Player 4.3 实测静音。播放前请看[等级与播放目标](docs/CLI_USAGE.md#等级与播放目标)。

从源码构建需要 Rust 1.98（[安装](https://rustup.rs/)），`rust-toolchain.toml` 已锁定版本。

### 构建与测试

默认构建不需要规范文件，包含帧语法、两种封装和 MDCT：

```bash
cargo build --locked --workspace
cargo test --locked --workspace
```

### 生成规范码表

从源码构建编码程序时，需要从 ETSI 规范生成码表。规范文件和码表源码都被 Git 忽略，构建包中只包含编译后的程序和配套文档。生成脚本需要 Python 3.9 或更新版本和 pypdf。

```bash
python3 -m pip install pypdf
```

```bash
python3 -c 'import json; [print(d["file"], d["url"]) for d in json.load(open("spec/MANIFEST.json"))["documents"]]' |
  while read -r file url; do curl -fL -o "spec/$file" "$url"; done
```

```bash
python3 tools/gen_spec_tables.py --tables all
```

生成脚本按 `spec/MANIFEST.json` 核对每个文件的字节数和 SHA-256。只需要部分功能时，可以[只生成其中一部分](docs/DEVELOPMENT.md#规范码表)。

### 编码第一个场景

准备几段采样数相同的 48 kHz 单声道 WAV，在同一目录写一个 `scene.txt`：

```text
object vocal.wav                 # 正前方
position 0 1 0

object guitar.wav                # 从左前跳到右前
position -1 1 0
gain -3
event 18944 0 position 1 1 0
```

坐标取 `[-1, 1]`，X 向右、Y 向前、Z 向上，事件用整数采样定位。使用构建包时，把程序所在目录加入 `PATH`，创建空目录 `out`，运行 `macinencode ajoc --core-channels 7 --cbr 256 scene.txt out` 即可。

从源码编成同一条七路动态核心、256 kbps 的码流可用以下命令。

```bash
export MACINENCODE_SPEC_TABLES="$(cd "${CARGO_TARGET_DIR:-target}/spec-tables" && pwd)"
cargo build --locked --release --all-features --bin macinencode
```

```bash
mkdir -p out
"${CARGO_TARGET_DIR:-target}/release/macinencode" ajoc --core-channels 7 --cbr 256 scene.txt out
```

`out/` 下得到 `scene.ac4` 和 `scene.mp4`。

## 基础用法

各模式共用一个命令。完整参数见 [CLI 用法指南](docs/CLI_USAGE.md)。下文假定程序已加入 `PATH`。命令不会覆盖已有文件。

| 命令 | 输入 | 输出 |
| --- | --- | --- |
| `macinencode` | Atmos ADM BWF，可选 LFE | A-JOC，超出预算时自动聚类 |
| `macinencode ajoc` | 1–20 个对象的场景，可选 LFE | A-JOC 对象码流 |
| `macinencode object` | 1–2 个对象的场景 | 直接编码对象码流 |
| `macinencode five-one` | 六声道 WAV | 声道式 5.1 码流 |
| `macinencode mono` | 单声道 WAV | 单声道码流 |

**由编码器选择核心路数**，在各路数中保护最差的对象，再取平均预测信噪比最高的一种：

```bash
mkdir -p out/quality
macinencode ajoc --core-channels quality --cbr 256 --auto-tune scene.txt out/quality
```

**限定播放目标**，只使用 Dolby Reference Player 常规模式下实测有声的配置：

```bash
mkdir -p out/drp
macinencode ajoc --core-channels balanced --cbr 768 --playback drp-default scene.txt out/drp
```

**作为库使用**，需要开启 `spec-tables` 和 `ajoc-tables` 两项 feature：

```rust
use macinencode_ac4_core::{
    AjocCoreLayout, AjocDownmix, AjocEncoder, AjocParameterCoding, ConstantBitRate, CoreAllocation,
    EditWindow, Error, Event, FrameDependency, GainRamps, AjocConfig, MdCompat, ObjectMetadata,
    RateControl, RoomPosition, Timeline, write_dynamic_ajoc_mp4,
};

/// 把两路 48 kHz 单声道 PCM 编成七路动态核心、256 kbps 的 MP4。
fn encode(vocal: &[f32], guitar: &[f32]) -> Result<Vec<u8>, Error> {
    let at = |x, y, z| RoomPosition { x, y, z };
    let objects = [
        ObjectMetadata {
            position: Timeline::fixed(at(0.0, 1.0, 0.0)),
            gain_db: Timeline::fixed(0.0),
        },
        ObjectMetadata {
            // 在采样 18944 从左前跳到右前。
            position: Timeline {
                initial: at(-1.0, 1.0, 0.0),
                events: vec![Event {
                    sample: 18_944,
                    duration: 0,
                    target: at(1.0, 1.0, 0.0),
                }],
            },
            gain_db: Timeline::fixed(-3.0),
        },
    ];
    let rate = RateControl::Constant(ConstantBitRate::new(256_000)?);
    let config = AjocConfig {
        downmix: AjocDownmix::Dynamic,
        aspx: false,
        lfe: false,
        scale_factor: 160,
        frame_limit_bytes: 16_384,
        gain_ramps: GainRamps::Reject,
        rate,
        allocation: CoreAllocation::Uniform,
        parameters: AjocParameterCoding::DENSE,
        dependency: FrameDependency::NONE,
        md_compat: MdCompat::Minimum,
    };
    let mut encoder = AjocEncoder::<7>::new(config, &objects)?;
    // 可以按任意长度分多次送入，码流与切分方式无关。
    let mut frames = encoder.push(&[vocal, guitar])?;
    let record = encoder.finish_into(&mut frames)?;
    let edit = EditWindow {
        delay: record.delay,
        samples: record.input_samples,
    };
    write_dynamic_ajoc_mp4(
        &frames,
        edit,
        AjocCoreLayout::Seven,
        objects.len(),
        false,
        rate,
    )
}
```

crate 尚未发布到 crates.io。

## 数据流

```text
对象 PCM + 元数据时间线（可选：上游聚类）
    → 预分析与整片选路（可选）
    → 按声像渲染的核心下混
    → MDCT → 比例因子与码率分配 → ASF 谱编码（可选 A-SPX）
    → QMF 二阶矩 → dry / wet 参数估计 → A-JOC 参数编码
    → 事件排块 → 核心与上混 OAMD
    → raw_ac4_frame（TOC、presentation、子流）
    → 同步帧 / MP4
```

模块职责、时间模型和依赖边界见[架构设计](docs/ARCHITECTURE.md)。

## 当前进度

| 里程碑 | 状态 | 摘要 |
| --- | --- | --- |
| 单声道 | ✅ 已验收 | ASF 长帧、两种封装，11 个标准信号通过 DRP 与 Librempeg |
| 直接编码对象 | ✅ 已验收（受限） | 1–2 个对象连同 OAMD |
| 声道式 5.1 | ✅ 已验收（受限） | 五个全带声道通过，靠近 LFE 上限的边界帧另有口径 |
| 静态核心 A-JOC | ✅ 已实解核对（受限） | 1–15 个对象，静态 5.0 核心，作为回归基线保留 |
| 动态核心与 A-SPX | ✅ 已实解核对（受限） | 五点动态下混和最小长帧 A-SPX |
| 独立 LFE | ✅ 已验收 | 动态核心加一路 LFE |
| 恒定码率 | ✅ 已验收 | 逐帧预算、统一偏移和 `fill_area` |
| 参数侧码率 | ✅ 已验收 | 参数带数、稀疏、缺席、入口间隔、时间差分、OAMD 复用 |
| 参数工具与 20 对象 | ✅ 已验收（有播放限制） | 粗量化、双数据点、去相关、约简、平滑、余量细化 |
| 多路核心与整片选择 | ✅ 已验收（有播放限制） | 5、7、9、11 路，自适应分配、内置评分、选路与调参 |

“已验收”指通过对应 ADR 限定的条件，不表示覆盖完整规范。各阶段的数据、复跑入口和未决项见[实施路线图](docs/ROADMAP.md)。

推进顺序：

1. 明确最小编码子集、输入契约和独立参考验收方法。
2. 建立有界 bit writer、所需语法写侧和结构性 round-trip 检查。
3. 打通受限核心音频编码，再连接固定下混、A-JOC 参数估计和 OAMD。
4. 通过独立参考解码和端到端质量检查后，再扩展码率控制、动态参数和输入覆盖。

## 已知限制

- **低码率失真。** 整片选路验收中，15 个对象、128 kbps 的入选方案里，最差对象的实测 SNR 只有 0.479 dB。18 和 20 个对象在 128 kbps 下即使开启调参也超出预算，编码会失败。
- **等级 7 静音。** 十一路核心或 18–20 个对象按规范须写 `md_compat = 7`，Dolby Reference Player 4.3.0.19350 的 5.1 输出在三种受测模式下均为静音。可用 `--playback` 排除这些配置。
- **少带数的串扰。** 参数带数为 7 时，同一平面上密集的对象仍会互相泄漏，增加核心路数不一定能消除。
- **输入受限。** 只接受 48 kHz。对象位置只能跳变，增益渐变有步数约定，尺寸和 diffuse 尚不支持。ADM 入口把有声的全带床声道转为静止对象，对运动位置采样。
- **没有感知模型。** 量化和选路使用信号域指标，不代表可闻质量。

完整清单见[路线图的已知限制](docs/ROADMAP.md#已知限制)。

## 范围与设计原则

1. 对象聚类位于上游，编码器负责下混、参数估计和写码流。只有 CLI 的 ADM 入口调用上游聚类，文本场景和核心库继续拒绝超出预算的输入。
2. 输入类型、PCM 形态和整数采样时间线由本项目定义，不借用解码器的视图。
3. 时序使用整数采样坐标，延迟作为编码结果报告，验收按已知值对齐，不用互相关搜索。
4. 每个子集须由独立解码器或数学依据验收，同源编解码往返不能证明正确性。
5. 规范条款、工程选择和待核对项分别标明，参数估计和感知算法不冒充规范要求。
6. 仓库不提交规范文件、派生码表、专有二进制、客户媒体和生成的音频。

首版的目标预算对齐常见 A-JOC 主节目配置：L3 为 15 个全带信号加可选 LFE，L4 为 20 个全带信号加可选 LFE，bed 的全带分量计入预算。这是产品预算，与 `md_compat` 等级分别核对。依据见 [ADR-0001](docs/decisions/0001-independent-encoder-boundary.md) 和 [ADR-0002](docs/decisions/0002-input-timeline-and-capability-profile.md)。

## 文档

| 文档 | 说明 |
| --- | --- |
| [CLI 用法指南](docs/CLI_USAGE.md) | 完整命令参数、场景格式和示例 |
| [架构设计](docs/ARCHITECTURE.md) | 边界、模块、时间模型、确定性和错误处理 |
| [实施路线图](docs/ROADMAP.md) | 各里程碑的结果、已知限制和未决项 |
| [验收方法与记录](docs/VERIFICATION.md) | 验收层次、参考工具和记录索引 |
| [开发指南](docs/DEVELOPMENT.md) | 规范码表、测试、CI 和提交约定 |
| [ADR 决策记录](docs/decisions/) | 25 份，记录每个子集的语法依据、取舍和验收条件 |

ADR 和验收记录只有中文版。

## 相关项目

| 项目 | 关系 |
| --- | --- |
| [MacinFormat ADM Core](https://github.com/SakuzyPeng/MacinFormat-ADM-Core) | 提供 ADM 读取和测试母带写入。 |
| [MacinCluster Audio Core](https://github.com/SakuzyPeng/MacinCluster-Audio-Core) | 命令行程序使用流式母版适配器和聚类规划器。 |
| [MacinDecode-AC4-Core](https://github.com/SakuzyPeng/MacinDecode-AC4-Core) | 独立的 AC-4 解码核心，用于交叉验证。两者没有源码、Git 路径或 crate 依赖，路线图和验收互不绑定 |

## 许可证

[MIT](LICENSE)。规范文件不在授权范围内，请从 ETSI 获取并遵守其条款。
