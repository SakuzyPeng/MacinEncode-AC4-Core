# MacinEncode-AC4-Core

独立的实验性 AC-4 编码器项目 · Rust 2024 · MSRV 1.98 · 禁用 unsafe

**当前状态：已实现有界 bit writer（含 `variable_bits` 与字节对齐）和同步帧 CRC。尚未实现码流语法和编码 API，不能生成 AC-4 码流。**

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

目前的测试只覆盖 bit writer 和 CRC，不涉及码流语法、码表或音频编码。
CI 不下载规范、媒体或专有编解码工具。

## 目录

- `crates/macinencode-ac4-core/`：编码核心 crate，目前含 bit writer 与同步帧 CRC，尚无编码 API。
- `docs/decisions/`：项目边界与后续架构决策。
- `.github/workflows/`：格式、Clippy 和测试入口。

## 参考与许可

规范基线为 ETSI TS 103 190-1 V1.4.1 与 TS 103 190-2 V1.3.1：
[Part 1](https://www.etsi.org/deliver/etsi_ts/103100_103199/10319001/01.04.01_60/ts_10319001v010401p.pdf)、
[Part 2](https://www.etsi.org/deliver/etsi_ts/103100_103199/10319002/01.03.01_60/ts_10319002v010301p.pdf)。
规范约束、工程选择和感知优化必须分别标明依据。

源码采用 [MIT License](LICENSE)。本项目是独立实现，与 Dolby Laboratories 无隶属、赞助或认可关系；
不作 Dolby 产品认证或合规声明。规范正文、规范派生数据、专有工具和客户媒体不纳入仓库。
