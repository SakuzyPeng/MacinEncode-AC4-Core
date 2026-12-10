# M8-7 字节统计

编码器为提交 `fca8756` 的库，与 `90a6749` 相同，Rust 1.98.0，在 Linux x86_64 上以 release 构建。计量器把各组设置分给多个线程编码，按固定顺序输出，结果与线程数无关。偏移、细化次数、dry、填充和帧长均来自该次运行，核心字节数留空，需在链接 ICLForge 的机器上补测。[逐项结果](results.csv) · [耗时](timing.csv)

## 输入与写法

三个场景都取自 M6 码率探针的粉噪对象，每路 196608 个采样，98 帧，位置和增益不变，增益都是 0 dB：

- noise5、noise15 沿用 [M8-1 字节统计](../m8-1-bytes-ce2a3a5/README.md)。noise5 的五个对象各独占一路核心。noise15 在这五个位置之外另有十个对象，每路核心都混入多个对象。
- noise20 在 noise15 之后补入 [M8-6 字节统计](../m8-6-bytes-df1b989/README.md)的 5 个对象。

带 LFE 时另加 M6 探针的 `lfe-60.wav`，即峰值 0.1 的 60 Hz 正弦。编码用比例因子上限 160、稠密矩阵、细量化、一个数据点、全部对象存在、不写去相关器、不平滑，`md_compat` 取缺省值。以下写法的全部组合共 192 组，每组先用统一偏移、再用余量细化各编一次，共 384 行：

| 标签 | 写法 |
| --- | --- |
| noise5、noise15、noise20 | 场景，5、15、20 个对象 |
| simple、aspx | 动态核心 SIMPLE 或 A-SPX |
| false、true | 有无 LFE |
| 128、256、768、1500 | 恒定码率（kbps） |
| none | 缺省，每帧请求入口 |
| n24+td+reuse | I 帧候选间隔 24 帧，开启时间差分和 OAMD 复用 |
| 23、7 | 参数带数 |
| uniform、refine | `CoreAllocation::Uniform` 或 `CoreAllocation::RefineWithFill` |

各列含义：

- `raised_frames` 为统一偏移大于 0 的帧数，`mean_offset` 为统一偏移的逐帧平均。
- `refined_frames` 为接受了细化的帧数，`refined_steps` 为细化的声道次数，`refined_l_r_c_ls_rs` 按 L、R、C、Ls、Rs 分列。
- `more_fill_frames` 为细化后填充多于统一偏移的帧数，只在逐帧入口的细化行给出。
- dry 为 `M3Record::dry_bits` 之和除以 8。`payload_bytes` 为实际帧长减去填充，即未填充的 raw 帧长。
- 超出帧预算时，`error` 列记下首个出错帧的报告，其余列留空。

计量器另做以下核对：

- 两种分配要么都可编，要么报告相同的错误。
- 逐帧入口时各帧互不依赖，计量器逐帧核对：
  - 两种分配的统一偏移相同；
  - 统一偏移为 0 或不留填充的帧不细化；
  - 没有接受细化的帧与统一偏移逐字节相同，记录也相同。

统一偏移的 SIMPLE noise15、noise20 共 64 行，与 [M8-6 字节统计](../m8-6-bytes-df1b989/results.csv)中 15、20 个对象的同配置结果逐列相同。逐帧入口、23 带、无 LFE 的 noise15 与 noise5 有 10 组也在 [M8-7 探针复现](../m8-7-replay-fca8756/README.md)之列，两种分配的帧数、放粗帧数、细化帧数、声道次数和填充都与 `results.json` 的摘要一致。

## 结果

noise15、SIMPLE、无 LFE 的每帧平均值，填充与 dry 的单位为字节：

| 码率（kbps） | 带数 | 跨帧写法 | 放粗帧 | 细化帧 | 声道次数 | 填充 统一 | 填充 细化 | dry 统一 | dry 细化 |
| ---: | ---: | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 128 | 23 | none | 97 | 93 | 220 | 23.2 | 5.8 | 409.2 | 409.3 |
| 128 | 23 | n24+td+reuse | 97 | 91 | 233 | 40.3 | 8.7 | 397.9 | 399.5 |
| 128 | 7 | none | 97 | 94 | 247 | 68.2 | 11.4 | 138.2 | 138.8 |
| 128 | 7 | n24+td+reuse | 97 | 87 | 217 | 75.1 | 14.4 | 129.6 | 130.3 |
| 256 | 23 | none | 97 | 87 | 211 | 102.2 | 22.5 | 437.9 | 441.2 |
| 256 | 23 | n24+td+reuse | 97 | 83 | 210 | 104.2 | 23.0 | 428.2 | 431.5 |
| 256 | 7 | none | 97 | 82 | 213 | 123.4 | 27.0 | 146.6 | 147.7 |
| 256 | 7 | n24+td+reuse | 97 | 85 | 209 | 123.8 | 28.6 | 137.1 | 137.7 |
| 768 | 23 | none | 97 | 76 | 184 | 150.6 | 59.0 | 515.4 | 516.6 |
| 768 | 23 | n24+td+reuse | 97 | 72 | 192 | 160.6 | 64.0 | 499.5 | 500.2 |
| 768 | 7 | none | 97 | 72 | 180 | 157.7 | 66.3 | 156.8 | 156.8 |
| 768 | 7 | n24+td+reuse | 97 | 81 | 194 | 163.8 | 67.5 | 145.4 | 145.6 |
| 1500 | 23 | none | 57 | 52 | 162 | 350.8 | 233.4 | 527.6 | 527.7 |
| 1500 | 23 | n24+td+reuse | 46 | 37 | 102 | 353.9 | 279.6 | 510.1 | 510.1 |
| 1500 | 7 | none | 26 | 23 | 68 | 504.2 | 454.0 | 157.6 | 157.6 |
| 1500 | 7 | n24+td+reuse | 18 | 15 | 33 | 543.7 | 518.5 | 146.3 | 146.3 |

- **填充。** 184 组可编配置中，128、256、768 kbps 都有 97 帧放粗。其中 72–94 帧接受细化，每个细化帧平均细化 2.25–2.80 路。细化后的填充依次为统一偏移的 14.5–29.8%、18.5–26.9% 和 34.7–42.1%。
- **1500 kbps。** 只有 0–63 帧放粗，统一偏移为 0 的帧不细化，细化后的填充为统一偏移的 64.6–100%。noise5 的 A-SPX 在 1500 kbps 下没有放粗的帧，8 组的两种分配结果相同。
- **逐帧。** 逐帧入口的 92 组共 9016 帧中，只有 noise15 SIMPLE 128 kbps 23 带无 LFE 的 1 帧细化后填充多于统一偏移。细化只要求整帧不超过预算，重算的 dry 或核心码字变短时，帧比统一偏移短。
- **偏移。** 逐帧入口时，两种分配的偏移逐帧相同。N = 24 三项合用时，细化改变了时间差分的前值，后续帧的统一偏移随之变化：92 组中有 18 组的平均偏移相差 0.01–0.02 级，放粗帧数和 I 帧数都不变。
- **dry。** 细化后各组的 dry 每帧增加 0.0–5.2 字节，相对统一偏移至多增加 0.97%。
- **声道。** 各声道的细化次数相近。全部配置合计 L、R、C、Ls、Rs 依次为 5854、5956、6364、6285 和 6103 次，noise15 各声道为 2217–2251 次。
- **超出预算。** 8 组超出帧预算，都是 noise20 在 128 kbps 下的 23 带，两种分配都在首帧报告同一错误。SIMPLE 无 LFE、有 LFE 分别至少需要 764、794 字节，与 M8-6 相同；A-SPX 为 784、814 字节。预算为 682 字节。
- **耗时。** `timing.csv` 记下同一线程先编统一偏移、再编细化所用的线程 CPU 时间，分辨率为 10 ms，随机器和负载变化。
  - 192 组合计从 1048.4 秒增至 1269.6 秒，为 1.21 倍。
  - 有细化的 176 组在 128、256、768、1500 kbps 下合计分别为 1.11、1.16、1.43 和 1.66 倍，单组为 0.97–2.53 倍。
  - 统一偏移从 0 起逐级试写，第 k 帧要写 `Δ_k + 1` 次。128 kbps 的平均偏移为 25.62–31.49 级，细化多出的至多五次试写占比较小；1500 kbps 的平均偏移不超过 1.05 级，占比较大。
- 所有场景的增益均为 0 dB，`M3Record::gain_deviations` 为空。恒定码率下帧长都补足预算。

## 复跑

从仓库根目录运行。`M8_REV` 选定编码器提交，计量器使用当前目录中的 `measure.rs`。可选的 `SEEK_DRIVER` 指向链接 ICLForge 的 M6 seek 驱动，给出时补测核心字节数，需与 Rust 程序在同一台机器运行。[驱动源码和构建说明](../m6-acceptance-863bd0f/README.md)

```sh
M8_REV=fca8756
M8_TARGET="$(cargo metadata --locked --no-deps --format-version 1 | python3 -c 'import json,sys; print(json.load(sys.stdin)["target_directory"])')"
export MACINENCODE_SPEC_TABLES="$M8_TARGET/spec-tables"
python3 tools/gen_spec_tables.py --tables all --out "$MACINENCODE_SPEC_TABLES"
cargo build --locked --release -p libm
cargo build --locked --release --example m1_signals
mkdir -p "$PWD/artifacts"
WORK="$(mktemp -d "$PWD/artifacts/m8-7-bytes.XXXXXX")"
mkdir "$WORK/signals" "$WORK/source"
"$M8_TARGET/release/examples/m1_signals" "$WORK/signals"
python3 docs/verification/m6-rate-probe-1cd980e/probe.py prepare "$WORK/signals" "$WORK/inputs"
git archive "$M8_REV" crates/macinencode-ac4-core/src | tar -x -C "$WORK/source"
rustc --edition 2024 -O --crate-type rlib --crate-name macinencode_ac4_core \
    --cfg 'feature="spec-tables"' --cfg 'feature="ajoc-tables"' \
    --extern libm="$M8_TARGET/release/liblibm.rlib" -L dependency="$M8_TARGET/release/deps" \
    "$WORK/source/crates/macinencode-ac4-core/src/lib.rs" -o "$WORK/libmacinencode_ac4_core.rlib"
rustc --edition 2024 -O docs/verification/m8-7-bytes-fca8756/measure.rs \
    --extern macinencode_ac4_core="$WORK/libmacinencode_ac4_core.rlib" -L dependency="$M8_TARGET/release/deps" -o "$WORK/measure"
"$WORK/measure" "$WORK/inputs" ${SEEK_DRIVER:+"$SEEK_DRIVER"} > "$WORK/results.csv"
```

Linux 上如需同时记录线程 CPU 时间，可在最后一条命令的 `"$WORK/inputs"` 后加 `--timing "$WORK/timing.csv"`。计时读取 `/proc/thread-self/stat`，macOS 上省略该选项即可复跑字节统计。

不给 `SEEK_DRIVER` 时，`results.csv` 的 SHA-256 为 `27524c15af22c48e07939ccadb5d5887f6c1dd7da8777a77238982a93a7555cf`，不随 `--timing` 改变。在 4 核上运行约 10 分钟。
