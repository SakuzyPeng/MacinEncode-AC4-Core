# 开发指南

贡献约定的完整版本见 [AGENTS.md](../AGENTS.md)。

## 环境

- Rust 1.98，由 `rust-toolchain.toml` 锁定，含 rustfmt 和 Clippy
- Python 3.9 或更新版本和 pypdf，用于生成规范码表。自动构建固定使用 Python 3.13 和 [pypdf 版本及校验值](../tools/requirements-build.txt)
- NumPy、SciPy、SoundFile 等，仅复跑验收脚本时需要，各记录单独列出

磁盘紧张时，把 `CARGO_TARGET_DIR` 指向已有的共享构建目录，或在被忽略的 `.cargo/config.toml` 里设置 `build.target-dir`。

## 基本检查

这三条命令不需要规范文件，CI 在 Linux x86_64 上运行相同检查：

```bash
cargo fmt --all -- --check
```

```bash
cargo clippy --locked --workspace --all-targets -- -D warnings
```

```bash
cargo test --locked --workspace
```

CI 另外运行 `python3 tools/test_ajoc_dry_quantization.py`，检查 A-JOC 标记电平的计算。

## 自动构建

[Build](../.github/workflows/build.yml) 在本仓库推送到 `main` 且 CI 成功后检出通过检查的提交。也可在 [Actions](https://github.com/SakuzyPeng/MacinEncode-AC4-Core/actions/workflows/build.yml) 手动运行，或推送 `v*` 标签触发。拉取请求只运行 CI。Build 只读仓库，产物保留 14 天，不创建 GitHub Release。

每个平台在对应架构的 [GitHub 托管运行器](https://docs.github.com/en/actions/reference/runners/github-hosted-runners) 上运行刚编出的程序。按系统和 CPU 选择产物。

| 系统 | x86_64 | arm64 | 包格式 |
| --- | --- | --- | --- |
| Linux | `x86_64-unknown-linux-musl` | `aarch64-unknown-linux-musl` | tar.gz |
| macOS | `x86_64-apple-darwin` | `aarch64-apple-darwin` | tar.gz |
| Windows | `x86_64-pc-windows-msvc` | `aarch64-pc-windows-msvc` | zip |

每个构建包包含 `macinencode`、CLI 指南、项目与第三方许可证以及 `BUILD.json`。构建记录包含提交、版本、目标平台和试编结果。解开 Actions 的外层 ZIP 后，在包所在目录运行 `shasum -a 256 -c *.sha256` 核对压缩包。在 PowerShell 中用 `Get-FileHash *.zip` 与同名 `.sha256` 文件比较。

本地复跑使用现有 Cargo 构建目录和 `spec/`，输出到 `artifacts/build/`。加 `--fetch-specs` 会用 curl 将清单里的文件取到临时目录，生成器先核对大小与 SHA-256，再解析文件。该选项不改动本地 `spec/`。加 `--check` 会先执行全功能 Clippy 和 release 测试，自动构建在 Linux x86_64 上启用此项。

```bash
python3 -m pip install --require-hashes --only-binary=:all: -r tools/requirements-build.txt
python3 tools/build_encoders.py --fetch-specs --check
```

[打包脚本](../tools/build_encoders.py) 用 8448 个采样的整数三角波分别试编单声道、双对象、5.1 和七路动态 A-JOC（A-SPX、256 kbps）。每种模式的 AC41 与 MP4 都须匹配基线 `a18f17b` 的完整 SHA-256。所有平台还通过 CLI 集成测试现场写入 BW64 和 RF64 母带，核对预算、LFE、两种封装和失败时的文件保护。试编只验证程序能运行和输出字节一致。变更码流写法时，先做对应的独立验收，再更新基线。规范文件、派生码表源码、测试音频和 Cargo 缓存均不随包上传。

## 规范码表

ASF 谱编码、A-JOC 和 A-SPX 需要的 Huffman 码本与数值表来自 ETSI 规范。规范文件和生成的码表源码只留在构建机上，不提交、不分发。

### 1. 获取规范文件

`spec/MANIFEST.json` 登记了每个文件的来源地址、字节数和 SHA-256。以下命令从 ETSI 下载全部文件到 `spec/`，包括两份 Huffman 码本附件：

```bash
python3 -c 'import json; [print(d["file"], d["url"]) for d in json.load(open("spec/MANIFEST.json"))["documents"]]' |
  while read -r file url; do curl -fL -o "spec/$file" "$url"; done
```

### 2. 生成码表

| 用途 | 需要的规范 | 生成命令 | Cargo feature |
| --- | --- | --- | --- |
| 单声道、直接编码对象、声道式 5.1 | Part 1 及附件 | `python3 tools/gen_spec_tables.py` | `spec-tables` |
| A-JOC 参数、声像目标和 A-SPX 码本 | Part 1、Part 2 及附件，TS 103 448 | `python3 tools/gen_spec_tables.py --tables ajoc` | `ajoc-tables` |
| 完整的 A-JOC 编码 | 全部 | `python3 tools/gen_spec_tables.py --tables all` | `spec-tables,ajoc-tables` |

脚本先核对字节数和 SHA-256，不符即报错。输出目录缺省为 `$CARGO_TARGET_DIR/spec-tables`，未设置时为 `target/spec-tables`。

| 文件 | 内容 |
| --- | --- |
| `asf_tables.rs` | ASF 码本、比例因子带和 QMF 窗 |
| `ajoc_tables.rs` | A-JOC 码本、参数带映射、dry 与 wet 量化值、去相关器系数、四种布局的声像目标 |
| `aspx_tables.rs` | A-SPX 码本与噪声表 |

更新代码后若提示缺少文件或常量，重新运行生成命令即可。

### 3. 构建与测试

编译时通过 `MACINENCODE_SPEC_TABLES` 找到码表：

```bash
export MACINENCODE_SPEC_TABLES="$(cd "${CARGO_TARGET_DIR:-target}/spec-tables" && pwd)"
```

```bash
cargo clippy --locked --workspace --all-targets --all-features -- -D warnings
```

```bash
cargo test --locked --workspace --all-features
```

改动依赖码表的代码时，这两条须在本地运行。默认 CI 保持无规范依赖。

### 4. 构建 CLI

```bash
cargo build --locked --release --all-features --bin macinencode
cargo test --locked --release --all-features --test adm
```

`macinencode-ac4-cli` 的 `encoding` feature 开启核心库两项码表和 ADM 依赖。上游格式库使用 crates.io 的 `macin-atmos`，聚类适配器和规划器使用同一 Git 提交。构建不要求相邻源码仓库。Linux 的 musl 构建需安装 `musl-tools`。更新依赖时同步核对打包脚本收集到的许可证。

## 测试覆盖

缺省 feature 的测试包括：

- bit writer、CRC、各子集的帧语法、OAMD、`dac4` 和 MP4，部分帧与测试外的位级原型逐字节比较
- 事件排块，与独立的逐采样参考轨迹比较
- 长帧 MDCT，按规范 IMDCT 伪代码重建
- 验收辅助例程的 WAV 读取、测试信号哈希和比较指标

开启码表后增加：

- 文本场景解析、ADM 输入与聚类、位置网格和独立 LFE
- 码表来源、QMF 延迟和 PCM 重建
- 量化、参数估计、码率分配、选路与调参
- 对历史码流的逐字节复现，防止既有写法无意改变
- 切分无关性：整段与任意切分的输出逐位相同

往返测试只检查结构，音频质量须由独立解码器验收，见[验收方法](VERIFICATION.md)。

## 独立对照脚本

| 脚本 | 用途 |
| --- | --- |
| `tools/gen_spec_tables.py` | 从规范文件生成码表 |
| `tools/check_ajoc_huffman.py` | A-JOC 参数编码的测试外原型 |
| `tools/check_ajoc_dry_quantization.py` | dry 量化的标记电平预测 |
| `tools/check_object_short_timing.py`、`tools/check_object_presentation_index.py` | 直接编码对象的短片时序与首帧索引变异，前者需要 DRP |
| `tools/check_ajoc_levels.py`、`tools/check_aspx.py`、`tools/check_ajoc_startup.py` | 各阶段的定向实解检查，需要外部解码器 |

## 提交约定

- Conventional Commit 风格，优先使用中文，一次提交一个逻辑变更。
- 规范逻辑引用具体条款，工程选择不写成规范要求。
- 新增能力须附 ADR，写明范围、依据和验收条件。
- 不提交规范文件、派生码表、专有二进制、客户媒体、凭据和生成的音频。实验产物放在被忽略的 `artifacts/`。
