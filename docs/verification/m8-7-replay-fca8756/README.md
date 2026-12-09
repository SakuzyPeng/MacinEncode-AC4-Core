# M8-7 探针复现

编码器为提交 `fca8756` 的正式例程 `m3_encode`，库与 `90a6749` 相同。Rust 1.98.0，在 Linux x86_64 上以 release 构建。按 [ADR-0019](../../decisions/0019-constant-rate-fill-refinement.md) 第 5 条，用 ADR-0011 两次试验登记的输入和选项重编，与登记的哈希逐字节比较。[逐条结果](results.json)

## 输入

`replay.py prepare` 从 [M6 码率探针](../m6-rate-probe-1cd980e/probe.py)的 prepare 输出重建三份记录所用的输入，只需 NumPy：

- noise15、noise5：场景与 WAV 原样取自探针输入，按 [M7-1 输入清单](../m7-1-b07e7f2/input-hashes.json)核对 SHA-256。
- 共享环绕双对象：7312.5 Hz 的 PCM16 正弦，弱、强对象峰值为 80 和 16000，按同一清单核对。
- 五锚点正弦：[M5 replay.py](../m5-acceptance-66e08f5/replay.py) 的五个 PCM16 正弦，按 M5 记录核对。
- `44a1569` [measure.py](../m6-cbr-followup-44a1569/measure.py) 的四组 float32 输入：五锚点正弦两端各补 4096 个零采样的 guarded，以及五路错位粉噪前 32768 个采样的 equal、descending、ascending 三种电平排列。

## 比较

`replay.py encode` 对每组输入各写统一偏移和余量细化两条流，选项为 `--dynamic-core` 或 `--aspx`、`--cbr K`，余量细化另加 `--refine-with-fill`，比例因子上限 160。

| 来源 | 输入 | 组数 | 比较 |
| --- | --- | ---: | --- |
| [allocation.json](../m6-cbr-followup-44a1569/allocation.json) | equal、descending、ascending × SIMPLE、A-SPX × 128、256、768 kbps | 18 | AC41 |
| [onsets.json](../m6-cbr-followup-44a1569/onsets.json) | 五锚点正弦与 guarded × SIMPLE、A-SPX × 128、256 kbps | 8 | AC41 |
| [shared.json](../m6-shared-allocation-52e031c/shared.json) | noise15、共享环绕双对象、noise5 的 SIMPLE、A-SPX | 16 | AC41、MP4 |

统一偏移与各记录登记的基线比较，余量细化与 `44a1569` 余量细化探针（`M6_PROBE_PRIORITY=fill`）登记的结果比较。

## 结果

84 条流的 AC41 全部与登记的 SHA-256 相同，其中共享声道的 32 条另比较 MP4，也全部相同。42 条细化流即 ADR-0011 两次试验的探针码流，两次试验的 DRP 与 ICLForge 读数因此也是正式编码器在这些输入上的结果。

- 各条的摘要记在 `results.json`，余量细化另报细化的帧数和声道次数。输出目录记作 `OUT`。
- 例如五路逐级衰减粉噪的 SIMPLE 256 kbps：统一偏移 17 帧放粗、填充 3105 字节；余量细化 14 帧细化 36 路次，填充 1496 字节，与 [ADR-0011](../../decisions/0011-dynamic-core-constant-bit-rate.md#声道电平与量化偏移) 的表格一致。
- noise15 的 SIMPLE 128 kbps 有 97 帧放粗，余量细化 93 帧共 220 路次，98 帧的填充合计从 2269 降到 565 字节。
- 三种电平排列只差 2 的整数次幂，块自适应比例因子随之平移，SIMPLE 的帧长、填充和细化次数在三种排列下相同。

## 复跑

从仓库根目录运行。`PROBE_INPUTS` 为 M6 码率探针 `probe.py prepare` 的输出目录，含 `noise15.txt`、`noise5.txt` 与 `pink-0.wav` 至 `pink-14.wav`。[探针输入的生成](../m8-6-bytes-df1b989/README.md#复跑)

```sh
M8_REV=fca8756
git switch --detach "$M8_REV"
python3 tools/gen_spec_tables.py --tables all
export MACINENCODE_SPEC_TABLES="$(cd "${CARGO_TARGET_DIR:-target}/spec-tables" && pwd)"
cargo build --locked --release --all-features --example m3_encode
M8_TARGET="$(cargo metadata --locked --no-deps --format-version 1 | python3 -c 'import json,sys; print(json.load(sys.stdin)["target_directory"])')"
git switch -
mkdir -p "$PWD/artifacts"
WORK="$(mktemp -d "$PWD/artifacts/m8-7-replay.XXXXXX")"
python3 docs/verification/m8-7-replay-fca8756/replay.py prepare "$PROBE_INPUTS" "$WORK/inputs"
python3 docs/verification/m8-7-replay-fca8756/replay.py encode "$M8_TARGET/release/examples/m3_encode" \
    "$WORK/inputs" "$WORK/streams" > "$WORK/results.json"
```

有任何一条不相同时 `encode` 以断言失败退出。在 4 核上用 4 个并行任务约 1.5 分钟。
