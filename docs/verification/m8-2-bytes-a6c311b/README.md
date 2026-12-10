# M8-2 字节统计

编码器为提交 `a6c311b` 的库，Rust 1.98.0，在 Linux x86_64 上以 release 构建。计量器把各组设置分给多个线程编码，按固定顺序输出，结果与线程数无关。偏移、dry、填充和帧长均来自该次运行，核心字节数留空，需在链接 ICLForge 的机器上补测。[逐项结果](results.csv)

## 输入与写法

noise15 和 noise5 沿用 [M8-1 字节统计](../m8-1-bytes-ce2a3a5/README.md)：M6 码率探针的粉噪对象，每路 196608 个采样，98 帧。jump15 使用 noise15 的输入，各对象在采样 `2048 m + 288`（m = 0, 1, …, 95）交替跳到关于原点对称的位置和原位，位置 (0, 0) 的对象不动。跳变时刻是第 m 帧参数窗的中点，即第二个数据点的起点。

编码用动态核心 SIMPLE、比例因子上限 160、稠密矩阵、全部对象存在，比较以下写法的全部组合：

| 标签 | 写法 |
| --- | --- |
| one | `AjocDataPoints::One`，缺省 |
| two | `AjocDataPoints::Two`，ADR-0014 M8-2 |
| 23、7 | 参数带数 |
| fine、coarse | `AjocQuantization` |
| none | 缺省，每帧请求入口 |
| n24+td+reuse | I 帧候选间隔 24 帧，开启时间差分和 OAMD 复用 |

固定量化超出 8192 字节的子流上限、恒定码率超出帧预算时，`error` 列记下首个出错帧的报告，其余列留空。

一个数据点、23 带的 40 行与 [M8-1 字节统计](../m8-1-bytes-ce2a3a5/results.csv)的同配置结果逐列相同。计量器在 4 核下运行一次，又用 `taskset -c 0,1` 限定 2 核复跑一次，两份 `results.csv` 逐字节相同。

## 结果

noise15 逐帧入口（none）的每帧平均值。dry 为 `M3Record::dry_bits` 之和除以 8，填充为 `fill_area` 的字节数，「—」表示超出恒定码率的帧预算。

| 码率（kbps） | 带数 | 量化 | 偏移 one | 偏移 two | dry one | dry two | 填充 one | 填充 two |
| ---: | ---: | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 128 | 23 | fine | 30.56 | — | 409.2 | — | 23.2 | — |
| 128 | 23 | coarse | 28.54 | — | 280.0 | — | 41.4 | — |
| 128 | 7 | fine | 27.24 | 29.02 | 138.2 | 311.1 | 68.2 | 42.3 |
| 128 | 7 | coarse | 26.86 | 27.94 | 95.8 | 217.7 | 67.5 | 54.6 |
| 256 | 23 | fine | 24.80 | — | 437.9 | — | 102.2 | — |
| 256 | 23 | coarse | 24.10 | 26.12 | 297.2 | 662.3 | 114.3 | 85.8 |
| 256 | 7 | fine | 23.40 | 24.24 | 146.6 | 337.9 | 123.4 | 99.3 |
| 256 | 7 | coarse | 23.15 | 23.78 | 100.5 | 232.6 | 116.7 | 113.2 |
| 768 | 23 | fine | 13.68 | 16.61 | 515.4 | 1208.0 | 150.6 | 175.4 |
| 768 | 23 | coarse | 13.07 | 15.00 | 349.6 | 826.2 | 165.7 | 160.9 |
| 768 | 7 | fine | 12.27 | 13.11 | 156.8 | 372.6 | 157.7 | 151.7 |
| 768 | 7 | coarse | 12.08 | 12.69 | 107.8 | 257.1 | 160.8 | 163.2 |
| 1500 | 23 | fine | 0.96 | 2.81 | 527.6 | 1277.7 | 350.8 | 252.7 |
| 1500 | 23 | coarse | 0.57 | 1.73 | 355.4 | 863.1 | 383.6 | 292.4 |
| 1500 | 7 | fine | 0.36 | 0.58 | 157.6 | 376.8 | 504.2 | 364.4 |
| 1500 | 7 | coarse | 0.28 | 0.46 | 108.4 | 259.4 | 523.8 | 437.9 |

- 两个数据点使 noise15 的 dry 增至单点的 2.16–2.43 倍，逐帧入口为 2.23–2.43 倍。I 帧的第二个数据点每行多写 1 位差分方式，75 行合每帧 9.4 字节。扣除这部分后，逐帧入口的每个半窗数据点仍比整窗单点多 8.7%–20.2%。
- 768 kbps 下 23 带的平均偏移升 2.93 级（细量化）和 1.93 级（粗量化），7 带升 0.84 和 0.61 级。1500 kbps 下 23 带细量化的偏移从 0.96 升到 2.81，偏移大于 0 的帧从 57 增至 94。
- 128 kbps 下 23 带两种量化都放不下：首帧至少需要 1349 字节（细量化）和 936 字节（粗量化），帧预算为 682 字节。256 kbps 下 23 带细量化在第 96 帧至少需要 1370 字节，超出 1365 字节的预算；粗量化可编，偏移从 24.10 升到 26.12。
- 7 带在四档码率下均可编。128 kbps 细量化的偏移从 27.24 升到 29.02（升 1.78 级），粗量化从 26.86 升到 27.94；后者仍低于 23 带细量化单点的 30.56。
- 帧尾填充在 13 组可编配置中有 11 组减少，1500 kbps 下 23 带细量化从 350.8 降到 252.7 字节。
- N = 24 三项合用时，两个数据点相对单点的 dry 增量比逐帧入口少：23 带少 3.4%–5.3%，7 带少 10.8%–12.0%。768 kbps 下 23 带细量化的增量从 692.6 降到 668.8 字节，偏移升 2.70 级。

jump15 单点的 dry 比 noise15 高 1.7%–11.1%，两个数据点的 dry 为单点的 2.13–2.36 倍。两个数据点的增量与 noise15 相近：768 kbps 下 23 带细量化分别为 690.6 和 692.6 字节。可编性与 noise15 相同：128 kbps 下 23 带首帧至少需要 1356 字节和 940 字节；256 kbps 下 23 带细量化在第 96 帧至少需要 1443 字节，N = 24 三项合用时为 1439 字节。

noise5 的两个半窗估计相同。两个数据点的 dry 是单点的两倍加第二个数据点 25 行的差分方式位：23 带细量化为 2 × 75.0 + 3.1 = 153.1 字节，开启时间差分后为 150.2 字节。各档平均偏移升 0–0.55 级。

固定量化的 48 组全部在某帧超出 8192 字节的子流上限。`error` 列报告首个超限帧；两个数据点使该帧提前时，报告的字节数可能小于单点，例如 noise5 下 23 带细量化单点为 8322 字节，两个数据点为 8226 字节。所有场景的增益均为 0 dB，`M3Record::gain_deviations` 为空。

## 复跑

从仓库根目录运行。`M8_REV` 选定编码器提交，计量器使用当前目录中的 `measure.rs`。可选的 `SEEK_DRIVER` 指向链接 ICLForge 的 M6 seek 驱动，给出时补测核心字节数，需与 Rust 程序在同一台机器运行。[驱动源码和构建说明](../m6-acceptance-863bd0f/README.md)

```sh
M8_REV=a6c311b
M8_TARGET="$(cargo metadata --locked --no-deps --format-version 1 | python3 -c 'import json,sys; print(json.load(sys.stdin)["target_directory"])')"
export MACINENCODE_SPEC_TABLES="$M8_TARGET/spec-tables"
python3 tools/gen_spec_tables.py --tables all --out "$MACINENCODE_SPEC_TABLES"
cargo build --locked --release -p libm
cargo build --locked --release --example m1_signals
mkdir -p "$PWD/artifacts"
WORK="$(mktemp -d "$PWD/artifacts/m8-2-bytes.XXXXXX")"
mkdir "$WORK/signals" "$WORK/source"
"$M8_TARGET/release/examples/m1_signals" "$WORK/signals"
python3 docs/verification/m6-rate-probe-1cd980e/probe.py prepare "$WORK/signals" "$WORK/inputs"
git archive "$M8_REV" crates/macinencode-ac4-core/src | tar -x -C "$WORK/source"
rustc --edition 2024 -O --crate-type rlib --crate-name macinencode_ac4_core \
    --cfg 'feature="spec-tables"' --cfg 'feature="ajoc-tables"' \
    --extern libm="$M8_TARGET/release/liblibm.rlib" -L dependency="$M8_TARGET/release/deps" \
    "$WORK/source/crates/macinencode-ac4-core/src/lib.rs" -o "$WORK/libmacinencode_ac4_core.rlib"
rustc --edition 2024 -O docs/verification/m8-2-bytes-a6c311b/measure.rs \
    --extern macinencode_ac4_core="$WORK/libmacinencode_ac4_core.rlib" -L dependency="$M8_TARGET/release/deps" -o "$WORK/measure"
"$WORK/measure" "$WORK/inputs" ${SEEK_DRIVER:+"$SEEK_DRIVER"} > "$WORK/results.csv"
```

不给 `SEEK_DRIVER` 时，`results.csv` 的 SHA-256 为 `cadb4c5288caf6cb58a9711768b4ffab260731eda57201dd3a172a7d713c5047`。
