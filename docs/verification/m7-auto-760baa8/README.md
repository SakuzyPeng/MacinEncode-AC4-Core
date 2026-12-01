# M7 自动选带实解验收

验收对象为合并提交 `760baa80694120afd2caa4b24b03699e6f382e0d` 的 release 例程。macOS arm64 和 Linux x86_64 各以 `--bands auto` 编码 81 条流。比较机用 M7-1 已验收的编码器对同一输入显式指定 7 或 23 带，逐字节核对 AC41 和 MP4，再用 DRP 和 ICLForge 解码自动选带输出。[逐流结果](results.json)

## 输入与工具

77 个输入文件来自 M7-1 的 `cases.py prepare`。其中 8 个浮点 WAV 的 libsndfile `PEAK` 块含生成时间。核对文件哈希时将该四字节字段换成登记批次的 Unix 时间 1796089375，整文件 SHA-256 随即与清单相同。实际编码读取原输入。[输入清单](../m7-1-b07e7f2/input-hashes.json)

| 编码器 | 平台 | SHA-256 |
| --- | --- | --- |
| 合并版 | macOS 27.2.1 arm64 | `d7b6171ed2026f62de1caa8bba98b1a45ba849082aa5e5c22a45094c1c761eca` |
| 合并版 | Debian 12.15 x86_64 | `abadc4eb33e190904ee7d36b7930e187d24ff0e9357e55669d7208e08b26eb94` |
| 显式带数对照 | M7-1 登记的 macOS arm64 例程 | `415b0bfc7f0fc9a4efaf151a276a36de3ceecd4b181f6be3d03d90057da38525` |

两平台使用 Rust 1.98.0 和同一规范清单生成的码表。Linux 使用 GNU x86_64 目标和 Debian GCC 12.2 链接，在 amd64 容器中实际执行。读回使用 ffprobe 8.0.1、DRP 4.3.0.19350 及 ICLForge `5b4d9cd`。seek、cold 和 forge-probe 的 SHA-256 均与 M7-1 登记值相同。[解码工具与构建说明](../m7-1-b07e7f2/README.md#复跑)

## 覆盖范围

- 对 M7-1 的每种 CBR 输入和设置调用自动选带。另在两种核心上测 127、129 kbps，比例因子上限 136、159、161，以及分别开启稀疏和缺席。五对象位置事件用于登记档位的 SNR 比较，另加完整十五对象位置事件检查帧预算。
- 11 条流取 7 带，70 条回退到 23 带。两平台所有封装均与旧版显式编码相同。53 条已有登记流逐项核对先前的结构、DRP 两种模式两种封装的 PCM、ICLForge 对象 PCM、各对象和核心声道 SNR、逐对象 1/3 倍频程能量误差。其余 28 条的声道、对象和频带测量列在本次结果中，频带顺序见 M7-1 记录的 `centers_hz`。[已登记的逐对象及频带测量](../m7-1-b07e7f2/quality.json)
- 在 3586 帧上核对 CRC、帧预算、子流边界、填充、MP4 样本及 DSI。从独立解析器给出的边界读取存在位、每个存在对象的带数码、稀疏掩码和 dry 索引，累计位数与两平台例程报告的字节数一致。3550 个入口在核心与上混模式下分别重建解码器，逐采样核对绝对对照并核对 OAMD 更新。另把 256 kbps 五路粉噪第 8 帧首行改成跨帧时间差分，连续对象 PCM 哈希相同，冷启在入口报缺少前值。
- 128 kbps、无 LFE 时，SIMPLE 和 A-SPX 的 noise15、共享环绕双对象、五对象位置事件分别达到原 23 带对照的平均与最低 SNR 门限。完整十五对象事件也能用 7 带写出。加入 LFE 后自动回退到 23 带，两种核心在第 2 帧的 683 字节预算下各至少需要 865 和 884 字节。两平台均拒绝这两个用例、静态核心自动选带和两种动态核心的固定量化自动选带。
- 合并版重跑原 M7-1 显式矩阵，269 条正例两种封装的 SHA-256 和 3 条拒绝诊断均与登记相同。M3–M6 缺省写法、CBR 和 603/604 字节边界的回归结果与 M7-1 记录逐项相同。[显式矩阵](../m7-1-b07e7f2/structure.json) · [历史回归记录](../m7-1-b07e7f2/regression.json)
- Rust 格式、四种 feature 组合的 Clippy 和测试均通过。缺省、仅 ASF、仅 A-JOC 和两者同时开启的测试数分别为 146、237、186 和 362。独立 A-JOC dry 量化原型的 3 项测试通过。

## 复跑

从仓库根目录运行。先准备 M7-1 的输入和解码工具。`BASELINE` 指向用 `b07e7f2` 或 `65841c6` 构建并单独保存的 release 全功能 `m3_encode`。比较机需要 NumPy、SoundFile、ffprobe 和 DRP。[输入、基线与解码器](../m7-1-b07e7f2/README.md#复跑)

```sh
M7_AUTO=docs/verification/m7-auto-760baa8
mkdir -p "$PWD/artifacts"
AUTO_WORK="$(mktemp -d "$PWD/artifacts/m7-auto-acceptance.XXXXXX")"
ln -s "$(cd "$M7_WORK/inputs" && pwd)" "$AUTO_WORK/inputs"
M7_TARGET="$(cargo metadata --locked --no-deps --format-version 1 | python3 -c 'import json,sys; print(json.load(sys.stdin)["target_directory"])')"
export MACINENCODE_SPEC_TABLES="$M7_TARGET/spec-tables"
python3 tools/gen_spec_tables.py --tables all --out "$MACINENCODE_SPEC_TABLES"
cargo build --locked --release --all-features --lib --example m3_encode
python3 "$M7_AUTO/acceptance.py" encode "$M7_TARGET/release/examples/m3_encode" "$AUTO_WORK/inputs" "$AUTO_WORK/mac"
```

在 Linux x86_64 上从同一提交构建例程，用同一份输入执行 `encode`，把结果放入 `AUTO_WORK/linux`。也可在共享输入与输出目录的容器中执行 Linux 例程，用转发原参数的包装器作为 `encode` 的编码器。最后在比较机运行下列命令，`AUTO_WORK/results.json` 给出各流的读回和音频测量。M3–M6 及显式矩阵的复跑命令沿用 M7-1 的 `regression.py` 和 `cases.py encode`。

```sh
python3 "$M7_AUTO/acceptance.py" verify "$AUTO_WORK" "$BASELINE" "$SEEK_DRIVER" "$COLD_DRIVER" "$FORGE_PROBE"
```

核对显式回归时，用 M7-1 的 `cases.py encode` 将合并版输出写入 `AUTO_WORK/explicit-m7`，用同目录的 `regression.py` 在 `AUTO_WORK` 下生成 `regression.json`。运行以下比较。

```sh
python3 - "$AUTO_WORK" <<'PY'
import hashlib, json, sys
from pathlib import Path
work = Path(sys.argv[1])
old = Path("docs/verification/m7-1-b07e7f2")
explicit = work / "explicit-m7"
registry = json.loads((old / "structure.json").read_text())
for key, row in registry["tracks"].items():
    hashes = {p.suffix: hashlib.sha256(p.read_bytes()).hexdigest()
              for p in (explicit / key).iterdir() if p.suffix in (".ac4", ".mp4")}
    assert hashes == row["hashes"], key
assert json.loads((explicit / "rejections.json").read_text()) == registry["rejections"]
assert json.loads((work / "regression.json").read_text()) == json.loads((old / "regression.json").read_text())
PY
```
