# M8-5 字节统计

编码器为提交 `cbfacab` 的库，Rust 1.98.0，在 Linux x86_64 上以 release 构建。计量器把各组设置分给多个线程编码，按固定顺序输出，结果与线程数无关。偏移、dry、wet、平滑带数、填充和帧长均来自该次运行，核心字节数留空，需在链接 ICLForge 的机器上补测。[逐项结果](results.csv)

## 输入与写法

noise15 和 noise5 沿用 [M8-1 字节统计](../m8-1-bytes-ce2a3a5/README.md)：M6 码率探针的粉噪对象，每路 196608 个采样，98 帧。noise5 的五个对象各独占一路核心，增益 0 dB。noise15 在这五个位置之外另有十个对象，位于锚点之间、锚点之后和房间中央，每路核心都混入多个对象。两个场景的位置和增益都不变，不触发元数据重置。

编码用动态核心 SIMPLE、比例因子上限 160、稠密矩阵、全部对象存在，在 128、256、768 和 1500 kbps 的恒定码率下比较以下写法的全部组合：

| 标签 | 写法 |
| --- | --- |
| 0、1、3、7、15 | `AjocParameterCoding::smoothing`，0 为不平滑，ADR-0017 M8-5 |
| 23、7 | 参数带数 |
| fine、coarse | `AjocQuantization` |
| one、two | `AjocDataPoints`，不写去相关器 |
| one 加一路去相关器 | 一个数据点，`AjocParameterCoding::decorrelators` 取 1 |
| none | 缺省，每帧请求入口 |
| n24+td+reuse | I 帧候选间隔 24 帧，开启时间差分和 OAMD 复用 |

固定量化在 M8-1 至 M8-4 的统计中都在某帧超出 8192 字节的子流上限，本次不测。恒定码率超出帧预算时，`error` 列记下首个出错帧的报告，其余列留空。dry、wet 为 `M3Record::dry_bits`、`M3Record::wet_bits` 之和除以 8，只计码字和各行的 `diff_type`。`smoothed_band_points` 为 `M3Record::smoothed_bands` 之和，即各帧各数据点沿用前值平滑的参数带数。

n = 0 的 192 行中，不写去相关器的 128 行与 [M8-4 字节统计](../m8-4-bytes-2a9f23e/results.csv)中稠密矩阵、不约简的同配置结果逐列相同。写一路去相关器的 64 行与 [M8-3 字节统计](../m8-3-bytes-929f7fc/results.csv)中稠密矩阵的同配置结果逐列相同，wet 也相同。

## 结果

noise15 一个数据点、细量化、不写去相关器的每帧平均值，dry 单位为字节，列标中的数字为平滑强度 n：

| 码率（kbps） | 带数 | 跨帧写法 | dry 0 | dry 1 | dry 3 | dry 7 | dry 15 | 偏移 0 | 偏移 7 | 偏移 15 |
| ---: | ---: | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 128 | 23 | none | 409.2 | 346.0 | 318.9 | 308.4 | 312.7 | 30.56 | 28.92 | 29.01 |
| 128 | 23 | n24+td+reuse | 397.9 | 320.2 | 292.9 | 284.5 | 284.3 | 29.17 | 27.83 | 27.81 |
| 128 | 7 | none | 138.2 | 118.3 | 109.9 | 107.7 | 111.6 | 27.24 | 26.96 | 26.98 |
| 128 | 7 | n24+td+reuse | 129.6 | 104.6 | 95.9 | 93.0 | 93.4 | 26.57 | 26.34 | 26.34 |
| 256 | 23 | none | 437.9 | 360.2 | 325.6 | 310.9 | 314.2 | 24.80 | 24.14 | 24.15 |
| 256 | 23 | n24+td+reuse | 428.2 | 335.1 | 300.2 | 287.1 | 286.1 | 24.34 | 23.67 | 23.66 |
| 256 | 7 | none | 146.6 | 123.2 | 113.4 | 110.3 | 113.8 | 23.40 | 23.21 | 23.22 |
| 256 | 7 | n24+td+reuse | 137.1 | 108.3 | 97.7 | 93.9 | 93.5 | 23.00 | 22.83 | 22.82 |
| 768 | 23 | none | 515.4 | 407.7 | 356.5 | 330.3 | 328.3 | 13.68 | 12.95 | 12.96 |
| 768 | 23 | n24+td+reuse | 499.5 | 359.1 | 298.9 | 272.5 | 262.8 | 13.35 | 12.48 | 12.43 |
| 768 | 7 | none | 156.8 | 128.5 | 115.5 | 110.1 | 112.9 | 12.27 | 12.10 | 12.08 |
| 768 | 7 | n24+td+reuse | 145.4 | 109.0 | 94.3 | 88.2 | 86.6 | 11.94 | 11.77 | 11.76 |
| 1500 | 23 | none | 527.6 | 416.0 | 361.8 | 334.0 | 330.7 | 0.96 | 0.52 | 0.55 |
| 1500 | 23 | n24+td+reuse | 510.1 | 363.0 | 297.9 | 268.3 | 256.0 | 0.70 | 0.39 | 0.39 |
| 1500 | 7 | none | 157.6 | 129.0 | 115.6 | 110.0 | 113.2 | 0.36 | 0.29 | 0.29 |
| 1500 | 7 | n24+td+reuse | 146.3 | 109.2 | 93.5 | 87.1 | 85.2 | 0.22 | 0.20 | 0.20 |

- noise5 的五个对象都是固定增益的独占锚点，dry 按增益取值，不读二阶矩（ADR-0017 第 4 条）。96 组配置在各强度下，除平滑带数外都与 n = 0 逐列相同。
- 平滑带数只取决于场景、带数、数据点数和强度，与码率、量化、去相关器和跨帧写法无关，因为二阶矩来自未编码的下混和对象。23 带一个数据点时，两个场景每帧平均平滑 22.3–22.5 个参数带，满数为 23。首帧没有前值，末帧的参数窗在输入之后、没有能量，两帧都不计数。另行逐帧抽查 768 kbps 的编码：第 0 帧和第 96 帧的参数窗都只有一部分输入，第 1 帧和第 96 帧有几个参数带因能量与前值相差超过 4 倍而重置。两个数据点时每帧平均为 43.4–44.3 个，满数为 46；除首末帧外，每帧常有一两个参数带重置。
- 不写时间差分时，每帧都是 I 帧，dry 只用频率差分，平滑仍使 dry 明显减少。各带的估计起伏互不相关，平滑后相邻参数带的取值更接近，频率差分随之变短。23 带细量化一个数据点、n = 7 时，四档码率的 dry 降到 n = 0 的 63–75%。44 组可编配置中，42 组的 dry 随 n 从 0 增至 7 逐级减少；40 组 n = 15 的 dry 多于 n = 7，例如 128 kbps 23 带细量化从 308.4 升到 312.7 字节。
- N = 24 三项合用时，依赖帧的 dry 行还可对上一帧做时间差分，平滑的收益更大。23 带细量化一个数据点时，n = 15 的 dry 降到 n = 0 的 50–72%。44 组可编配置的 dry 都随 n 从 0 增至 7 逐级减少，36 组 n = 15 不多于 n = 7。同一强度下，三项合用的 dry 在 n = 0 时为逐帧入口的 90.3–99.0%，n = 15 时为 72.9–97.7%。
- 恒定码率下，省下的位数使平均偏移降低。逐帧入口时最多降 2.04 级（768 kbps 23 带细量化两个数据点，n = 7）；N = 24 三项合用时最多降 2.49 级（同一配置，n = 15）。1500 kbps 下偏移原本接近 0，省下的位数多由填充吸收。例如 23 带细量化一个数据点在 N = 24 三项合用时，n = 15 的填充从 353.9 升到 493.1 字节，偏移大于 0 的帧从 46 降到 26。
- 写一路去相关器时，wet 估计所用的对象二阶矩一并平滑，wet 也减少。逐帧入口时，各强度的 wet 为 n = 0 的 90.3–99.1%。N = 24 三项合用时 wet 行也做时间差分，n = 15 的 wet 为 n = 0 的 63.1–75.8%。例如 768 kbps 23 带细量化从 209.4 降到 133.4 字节。
- 32 行超出帧预算。128 kbps 的 30 行都在首帧出错，首帧没有前值，各强度报告的字节数与 n = 0 相同：23 带细量化两个数据点至少需要 1349 字节，粗量化两个数据点需要 936 字节，细量化写一路去相关器需要 854 字节，预算为 682 字节。256 kbps 23 带细量化两个数据点在 n = 0 时第 96 帧至少需要 1370 字节，预算为 1365 字节；n ≥ 1 时两种跨帧写法都可编，逐帧入口的平均偏移为 26.29–26.76。
- 所有场景的增益均为 0 dB，`M3Record::gain_deviations` 为空。恒定码率下帧长都补足预算，帧长列与 n 无关。

## 复跑

从仓库根目录运行。`M8_REV` 选定编码器提交，计量器使用当前目录中的 `measure.rs`。可选的 `SEEK_DRIVER` 指向链接 ICLForge 的 M6 seek 驱动，给出时补测核心字节数，需与 Rust 程序在同一台机器运行。[驱动源码和构建说明](../m6-acceptance-863bd0f/README.md)

```sh
M8_REV=cbfacab
M8_TARGET="$(cargo metadata --locked --no-deps --format-version 1 | python3 -c 'import json,sys; print(json.load(sys.stdin)["target_directory"])')"
export MACINENCODE_SPEC_TABLES="$M8_TARGET/spec-tables"
python3 tools/gen_spec_tables.py --tables all --out "$MACINENCODE_SPEC_TABLES"
cargo build --locked --release -p libm
cargo build --locked --release --example m1_signals
mkdir -p "$PWD/artifacts"
WORK="$(mktemp -d "$PWD/artifacts/m8-5-bytes.XXXXXX")"
mkdir "$WORK/signals" "$WORK/source"
"$M8_TARGET/release/examples/m1_signals" "$WORK/signals"
python3 docs/verification/m6-rate-probe-1cd980e/probe.py prepare "$WORK/signals" "$WORK/inputs"
git archive "$M8_REV" crates/macinencode-ac4-core/src | tar -x -C "$WORK/source"
rustc --edition 2024 -O --crate-type rlib --crate-name macinencode_ac4_core \
    --cfg 'feature="spec-tables"' --cfg 'feature="ajoc-tables"' \
    --extern libm="$M8_TARGET/release/liblibm.rlib" -L dependency="$M8_TARGET/release/deps" \
    "$WORK/source/crates/macinencode-ac4-core/src/lib.rs" -o "$WORK/libmacinencode_ac4_core.rlib"
rustc --edition 2024 -O docs/verification/m8-5-bytes-cbfacab/measure.rs \
    --extern macinencode_ac4_core="$WORK/libmacinencode_ac4_core.rlib" -L dependency="$M8_TARGET/release/deps" -o "$WORK/measure"
"$WORK/measure" "$WORK/inputs" ${SEEK_DRIVER:+"$SEEK_DRIVER"} > "$WORK/results.csv"
```

不给 `SEEK_DRIVER` 时，`results.csv` 的 SHA-256 为 `f52ed8343d81d55048d91ca109fe4d325bdb265255011ee7880242f309544786`。在 4 核上运行约 35 分钟。
