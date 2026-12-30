# Repository Guidelines

## 项目范围

本仓库是独立的实验性 AC-4 编码器项目，把 48 kHz PCM 和对象元数据编成同步帧与 MP4。
主线是 A-JOC 对象编码，支持 5、7、9、11 路动态核心、1–20 个全带对象和可选独立 LFE，另有单声道、直接编码对象、声道式 5.1 和静态核心子集。
各项能力的验收结果、已知限制和未决项见 `docs/ROADMAP.md`，验收记录与复跑入口见 `docs/VERIFICATION.md`。
核心库不做对象聚类。命令行程序 `macinencode` 的 ADM 入口调用 MacinFormat 和 MacinCluster，文本场景保持严格预算。
范围依据见 `docs/decisions/0001-independent-encoder-boundary.md`。

不得把本项目的实现、路线图或阶段条件回挂到 MacinDecode-AC4-Core。
共享 DSP 需要实际复用证据和单独决策，不为未来可能的需求提前拆库。

## 代码与文档

- 使用 Rust 2024、MSRV 1.98 和 rustfmt 默认格式；禁止 unsafe。
- 命令、文件名、类型、函数、测试和注释按功能命名。阶段编号仅用于路线图、决策和历史验收记录。
- 代码标识符和公共 API 使用英文；回复、贡献说明、评审与仓库文档优先使用中文。
- crates 位于 `crates/`，决策记录位于 `docs/decisions/`；核心库为 `macinencode-ac4-core`，文件输入和命令行程序位于 `macinencode-ac4-cli`。
- `README.md` 只写概览，并与 `README.en.md` 同步更新。参数写入 `docs/CLI_USAGE.md`，阶段结果和限制写入 `docs/ROADMAP.md`，逐项读数留在 ADR 和验收记录。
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
A-JOC 使用 `ajoc-tables`，命令见 `docs/DEVELOPMENT.md`。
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
