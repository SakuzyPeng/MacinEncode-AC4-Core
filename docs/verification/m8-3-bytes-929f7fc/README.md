# M8-3 字节统计

编码器为提交 `929f7fc` 的库，Rust 1.98.0，在 Linux x86_64 上以 release 构建。计量器把各组设置分给多个线程编码，按固定顺序输出，结果与线程数无关。偏移、dry、wet、填充和帧长均来自该次运行，核心字节数留空，需在链接 ICLForge 的机器上补测。[逐项结果](results.csv)

## 输入与写法

noise15 和 noise5 沿用 [M8-1 字节统计](../m8-1-bytes-ce2a3a5/README.md)：M6 码率探针的粉噪对象，每路 196608 个采样，98 帧。noise5 的五个对象各独占一路核心。noise15 在这五个位置之外另有十个对象，位于锚点之间、锚点之后和房间中央，每路核心都混入多个对象。

编码用动态核心 SIMPLE、比例因子上限 160、每帧一个数据点、全部对象存在，比较以下写法的全部组合：

| 标签 | 写法 |
| --- | --- |
| 0 | 不写去相关器，缺省 |
| 1、2、3 | `AjocParameterCoding::decorrelators`，ADR-0015 M8-3 |
| dense、sparse | 稠密矩阵，或开启 `AjocParameterCoding::sparse` |
| 23、7 | 参数带数 |
| fine、coarse | `AjocQuantization` |
| none | 缺省，每帧请求入口 |
| n24+td+reuse | I 帧候选间隔 24 帧，开启时间差分和 OAMD 复用 |

固定量化超出 8192 字节的子流上限、恒定码率超出帧预算时，`error` 列记下首个出错帧的报告，其余列留空。

不写去相关器、稠密矩阵的 80 行与 [M8-2 字节统计](../m8-2-bytes-a6c311b/results.csv)中一个数据点的同配置结果逐列相同，可编各行的 wet 均为 0。计量器在 4 核下运行一次，又用 `taskset -c 0,1` 限定 2 核复跑一次，两份 `results.csv` 逐字节相同。

## 结果

noise15 逐帧入口（none）、稠密矩阵的每帧平均值。dry、wet 为 `M3Record::dry_bits`、`M3Record::wet_bits` 之和除以 8，标签后的数字为去相关器个数 K，「—」表示超出恒定码率的帧预算。

| 码率（kbps） | 带数 | 量化 | 偏移 0 | 偏移 1 | 偏移 2 | 偏移 3 | dry 0 | wet 1 | wet 2 | wet 3 |
| ---: | ---: | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 128 | 23 | fine | 30.56 | — | — | — | 409.2 | — | — | — |
| 128 | 23 | coarse | 28.54 | 31.34 | — | — | 280.0 | 163.6 | — | — |
| 128 | 7 | fine | 27.24 | 27.72 | 28.39 | 29.22 | 138.2 | 65.4 | 129.7 | 193.4 |
| 128 | 7 | coarse | 26.86 | 27.23 | 27.56 | 28.02 | 95.8 | 46.4 | 91.6 | 136.6 |
| 256 | 23 | fine | 24.80 | 26.00 | 27.53 | 30.41 | 437.9 | 219.7 | 441.2 | 665.1 |
| 256 | 23 | coarse | 24.10 | 24.84 | 25.66 | 26.64 | 297.2 | 155.5 | 309.9 | 462.6 |
| 256 | 7 | fine | 23.40 | 23.69 | 23.94 | 24.24 | 146.6 | 64.4 | 127.2 | 188.9 |
| 256 | 7 | coarse | 23.15 | 23.40 | 23.61 | 23.77 | 100.5 | 45.6 | 89.7 | 132.9 |
| 768 | 23 | fine | 13.68 | 14.58 | 15.42 | 16.19 | 515.4 | 210.7 | 417.6 | 620.8 |
| 768 | 23 | coarse | 13.07 | 13.66 | 14.26 | 14.82 | 349.6 | 151.1 | 296.8 | 438.9 |
| 768 | 7 | fine | 12.27 | 12.56 | 12.78 | 13.03 | 156.8 | 63.7 | 125.7 | 186.3 |
| 768 | 7 | coarse | 12.08 | 12.27 | 12.48 | 12.65 | 107.8 | 45.2 | 88.4 | 131.2 |
| 1500 | 23 | fine | 0.96 | 1.33 | 1.87 | 2.44 | 527.6 | 210.2 | 415.7 | 616.9 |
| 1500 | 23 | coarse | 0.57 | 0.91 | 1.17 | 1.48 | 355.4 | 150.1 | 295.8 | 436.8 |
| 1500 | 7 | fine | 0.36 | 0.42 | 0.45 | 0.56 | 157.6 | 63.4 | 125.1 | 185.5 |
| 1500 | 7 | coarse | 0.28 | 0.33 | 0.40 | 0.43 | 108.4 | 45.2 | 88.3 | 130.9 |

- noise15 的 wet 大致与 K 成正比。每路去相关器每帧的 wet，23 带细量化为 205.6–221.7 字节，粗量化为 145.6–163.6 字节；7 带为 61.8–65.4 和 43.6–46.4 字节。每路是同配置不写去相关器时 dry 的 0.39–0.58 倍。
- 恒定码率下 wet 占用帧预算，平均偏移随 K 升高。写三路时，256 kbps 下 23 带细量化从 24.80 升到 30.41（升 5.61 级），粗量化升 2.54 级，7 带升 0.84 和 0.62 级。768 kbps 下 23 带升 2.51 和 1.75 级，7 带升 0.76 和 0.57 级。
- 128 kbps 下 23 带细量化写任何去相关器都放不下：首帧至少需要 854、1080、1304 字节，帧预算为 682 字节。粗量化写一路可编，偏移从 28.54 升到 31.34。写两路、三路时首帧至少需要 778、939 字节，稀疏矩阵为 765、927 字节。N = 24 三项合用时首帧仍是 I 帧，报告的字节数相同。7 带在四档码率下写三路仍可编，128 kbps 细量化的偏移从 27.24 升到 29.22。
- 同一核心下 dry 行与 K 无关（ADR-0015 M8-3 自查的编码器用例），恒定码率下稠密矩阵的 dry 差别来自偏移。dry 随偏移升高而减少，256 kbps 下 23 带细量化从 437.9 降到 409.5 字节。1500 kbps 下偏移接近 0，dry 的变化不超过 0.3 字节。
- 1500 kbps 下 wet 多由帧尾填充吸收：23 带细量化的填充从 350.8 降到 258.9 字节，偏移大于 0 的帧从 57 增至 94；7 带粗量化的填充从 523.8 降到 448.1 字节。128、256 kbps 下可编三路的 6 组配置，填充都少于不写去相关器；768 kbps 下 4 组中 3 组增加。
- noise15 的 wet 行几乎都非零，稀疏矩阵每帧只少写 0–1.7 字节 wet。7 带稀疏矩阵的 dry 节省在 K 较大时减少：7 带零行在 I 帧占 7 位，只有一路 dry 零行而 wet 行都非零的对象，K ≥ 2 时省下的位数不再多于 5 + K 个存在标志，改写稠密矩阵（ADR-0015 第 2 条）。依赖帧的零行另有 1 位差分方式，N = 24 三项合用时这一变化推迟到 K = 3。例如 768 kbps 下 7 带粗量化，逐帧入口的 dry 节省在 K = 2 时从 10.5 降到 5.4 字节，N = 24 时在 K = 3 从 11.6 降到 6.2 字节。23 带零行有 23 位，没有这一变化。
- N = 24 三项合用时，noise15 稠密矩阵的 wet 比逐帧入口少 0–2.3%，dry 少 1.0–7.3%。

noise5 的五个对象各独占一路核心，任何 K 下 wet 都为零（ADR-0015 第 4 条），dry 与 K 无关。稠密矩阵每个对象每路写一个零行，wet 码字为每路每帧 14.4 字节（23 带）和 4.4 字节（7 带）。N = 24 三项合用时依赖帧每行另有 1 位差分方式，为 15.0 和 5.0 字节。稀疏矩阵省略全部 wet 行，不写 wet 码字，只多出不计入 `wet_bits` 的 K 个存在标志。各档平均偏移在稠密矩阵下升 0–0.34 级，稀疏矩阵下升 0–0.06 级。

固定量化的 128 组全部在某帧超出 8192 字节的子流上限。固定量化下核心和 dry 行与 K 无关，同一帧的字节数随 K 增加；去相关器使首个超限帧提前时，报告的字节数可能变小，例如 noise15 下 7 带细量化稠密矩阵写一路为 8537 字节，写两路为 8217 字节。所有场景的增益均为 0 dB，`M3Record::gain_deviations` 为空。

## 复跑

从仓库根目录运行。`M8_REV` 选定编码器提交，计量器使用当前目录中的 `measure.rs`。可选的 `SEEK_DRIVER` 指向链接 ICLForge 的 M6 seek 驱动，给出时补测核心字节数，需与 Rust 程序在同一台机器运行。[驱动源码和构建说明](../m6-acceptance-863bd0f/README.md)

```sh
M8_REV=929f7fc
M8_TARGET="$(cargo metadata --locked --no-deps --format-version 1 | python3 -c 'import json,sys; print(json.load(sys.stdin)["target_directory"])')"
export MACINENCODE_SPEC_TABLES="$M8_TARGET/spec-tables"
python3 tools/gen_spec_tables.py --tables all --out "$MACINENCODE_SPEC_TABLES"
cargo build --locked --release -p libm
cargo build --locked --release --example m1_signals
mkdir -p "$PWD/artifacts"
WORK="$(mktemp -d "$PWD/artifacts/m8-3-bytes.XXXXXX")"
mkdir "$WORK/signals" "$WORK/source"
"$M8_TARGET/release/examples/m1_signals" "$WORK/signals"
python3 docs/verification/m6-rate-probe-1cd980e/probe.py prepare "$WORK/signals" "$WORK/inputs"
git archive "$M8_REV" crates/macinencode-ac4-core/src | tar -x -C "$WORK/source"
rustc --edition 2024 -O --crate-type rlib --crate-name macinencode_ac4_core \
    --cfg 'feature="spec-tables"' --cfg 'feature="ajoc-tables"' \
    --extern libm="$M8_TARGET/release/liblibm.rlib" -L dependency="$M8_TARGET/release/deps" \
    "$WORK/source/crates/macinencode-ac4-core/src/lib.rs" -o "$WORK/libmacinencode_ac4_core.rlib"
rustc --edition 2024 -O docs/verification/m8-3-bytes-929f7fc/measure.rs \
    --extern macinencode_ac4_core="$WORK/libmacinencode_ac4_core.rlib" -L dependency="$M8_TARGET/release/deps" -o "$WORK/measure"
"$WORK/measure" "$WORK/inputs" ${SEEK_DRIVER:+"$SEEK_DRIVER"} > "$WORK/results.csv"
```

不给 `SEEK_DRIVER` 时，`results.csv` 的 SHA-256 为 `99653250ac259c277ca07b9389560fdfc2b7a45c9040f9d4d562a4866ce42dec`。
