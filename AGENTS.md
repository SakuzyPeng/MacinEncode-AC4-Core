# Repository Guidelines

## 项目范围

本仓库是独立的实验性 AC-4 编码器项目。当前能写出 M1 帧语法及其同步帧和 MP4 封装；开启 `spec-tables` 后，能把 48 kHz
单声道 PCM 编成实验性 M1 码流。块自适应上限 160 和 136 在 Dolby Reference Player 和 Librempeg 上均通过
M1 音频验收的 11 个标准信号，M1 四层验收均已通过。扩展瞬态用例仍有频带误差超限，见 ADR-0003。
M2 能把 1 或 2 个直接编码对象连同 OAMD 编成实验性码流，已通过 ADR-0004 限定的验收。
增益轨迹按编码所用步数约定核对，随机访问覆盖入口的绝对元数据和已测 PCM 区间。DRP 显式对象模式的短片首尾偏差见 ADR-0004。
作为 M3 前置，声道式 5.1 的五个全带声道已在 DRP 和 Librempeg 通过音频验收，跨平台哈希一致。
LFE 的 300 Hz 整周期输入首尾帧 SNR 低于本轮门限，边界帧的验收口径留到 M3 扩展 LFE 时再定，见 ADR-0005。
A-JOC 参数的 Huffman 写入器已用于 DRP 单对象受控码流，见 ADR-0007、ADR-0008。
M3 能把 1–15 个动态对象编成静态 5.0 核心的受限 A-JOC 实验性码流。DRP 已验证五个锚点。DRP 和 ICLForge 已逐采样核对路由分离的同带弱对象，21 份输入跨平台哈希一致。共享环绕声道的剩余衰减、固定增益偏差和完整验收范围见 ADR-0008。
M4-1 已实现动态五点核心。测试核对了 20 条历史 SIMPLE 码流的 SHA-256，其中 8 条由公开写帧器直接复现，另 12 条由测试辅助函数构造。
五锚点、同带双对象和 15 对象场景的 DRP、ICLForge 实解对照及 M4-2 的长帧 A-SPX 提案见 ADR-0009（Proposed）。
首条路线为不含对象聚类的受限 A-JOC 编码；对象聚类由可选上游提供，并在独立项目中研究。
范围依据见 `docs/decisions/0001-independent-encoder-boundary.md`。

不得把本项目的实现、路线图或阶段条件回挂到 MacinDecode-AC4-Core。
共享 DSP 需要实际复用证据和单独决策，不为未来可能的需求提前拆库。

## 代码与文档

- 使用 Rust 2024、MSRV 1.98 和 rustfmt 默认格式；禁止 unsafe。
- 代码标识符和公共 API 使用英文；回复、贡献说明、评审与仓库文档优先使用中文。
- crates 位于 `crates/`，决策记录位于 `docs/decisions/`；当前核心为 `macinencode-ac4-core`。
- 校验长度、位宽、索引和溢出，返回结构化错误；时序使用整数采样坐标。
- 规范逻辑引用 `TS103190-1:v1.4.1:<clause>` 或 Part 2 对应条款。参数估计和感知算法不得伪造规范依据。
- L3 15+1、L4 20+1 是目标主节目配置预算；不能直接冒充 `md_compat` 的完整规范约束。
- 未形成实际用例前不冻结输入 API，不添加假编码成功路径或仅返回默认值的算法占位实现。

## 构建与验证

```bash
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
```

改动依赖码表的代码时，另在本地生成相应部分的码表并运行 Clippy 和测试。ASF 使用 `spec-tables`，
A-JOC 使用 `ajoc-tables`，命令见 README。
生成的码表只放在构建目录，不提交。

本机器空间紧张。优先复用已有 `CARGO_TARGET_DIR` 或本机 Cargo 配置，不创建独立大缓存，不复制
参考仓库的 target、媒体或工具目录。外置 cache 盘可能断开，使用前检查可用性。

测试贴近实现，覆盖有效输入、越界、溢出和时间线边界。项目骨架无需假测试。
结构性 round-trip 与音频质量验收分开；音频编码必须有独立参考依据，不能只以同源解码器自验。
按实现子集推进，对涉及未决语义的功能单独验收，不要求另一仓库的全部研究完成。

## 提交与本地资料

提交使用简洁的 Conventional Commit 风格，优先中文，一次提交一个逻辑变更。
规范 PDF、规范派生表、专有二进制、客户媒体、凭据和生成的音频不提交。
后续本地工具配置放入 `.env.local`，实验产物放入 `artifacts/`；提交可复现的来源记录和必要摘要。
