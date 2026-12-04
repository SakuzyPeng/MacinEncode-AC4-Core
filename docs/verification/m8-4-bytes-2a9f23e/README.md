# M8-4 字节统计

编码器为提交 `2a9f23e` 的库，Rust 1.98.0，在 Linux x86_64 上以 release 构建。计量器把各组设置分给多个线程编码，按固定顺序输出，结果与线程数无关。偏移、dry、约简的对象帧数、填充和帧长均来自该次运行，核心字节数留空，需在链接 ICLForge 的机器上补测。[逐项结果](results.csv)

## 输入与写法

noise15 和 noise5 沿用 [M8-1 字节统计](../m8-1-bytes-ce2a3a5/README.md)：M6 码率探针的粉噪对象，每路 196608 个采样，98 帧。noise5 的五个对象各独占一路核心，增益 0 dB，dry 行在各参数带取同一级。noise15 在这五个位置之外另有十个对象，位于锚点之间、锚点之后和房间中央，每路核心都混入多个对象。

编码用动态核心 SIMPLE、比例因子上限 160、全部对象存在、不写去相关器，在 128、256、768 和 1500 kbps 的恒定码率下比较以下写法的全部组合：

| 标签 | 写法 |
| --- | --- |
| off、on | 缺省不约简，或开启 `AjocParameterCoding::reduce_bands`，ADR-0016 M8-4 |
| 23、7 | 流的参数带数 |
| fine、coarse | `AjocQuantization` |
| dense、sparse | 稠密矩阵，或开启 `AjocParameterCoding::sparse` |
| one、two | `AjocDataPoints` |
| none | 缺省，每帧请求入口 |
| n24+td+reuse | I 帧候选间隔 24 帧，开启时间差分和 OAMD 复用 |

固定量化在 M8-1 至 M8-3 的统计中都在某帧超出 8192 字节的子流上限，本次不测。恒定码率超出帧预算时，`error` 列记下首个出错帧的报告，其余列留空。`reduced_object_frames` 为 `M3Record::reduced_objects` 之和，即以少于流的带数写出的对象帧数。dry 为 `M3Record::dry_bits` 之和除以 8，只计码字和各行的 `diff_type`，不计带数码值和稀疏掩码。

不约简的 256 行中，稠密矩阵的 128 行与 [M8-2 字节统计](../m8-2-bytes-a6c311b/results.csv)的同配置结果逐列相同，一个数据点的 128 行与 [M8-3 字节统计](../m8-3-bytes-929f7fc/results.csv)不写去相关器的同配置结果逐列相同。

## 结果

noise5 逐帧入口（none）、细量化、一个数据点的每帧平均值，dry 与填充单位为字节：

| 码率（kbps） | 带数 | 矩阵 | dry 不约简 | dry 约简 | 偏移 不约简 | 偏移 约简 | 填充 不约简 | 填充 约简 |
| ---: | ---: | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 128 | 23 | 稠密 | 75.0 | 6.2 | 26.16 | 25.71 | 72.8 | 77.4 |
| 128 | 23 | 稀疏 | 17.3 | 6.2 | 25.82 | 25.71 | 78.6 | 77.4 |
| 128 | 7 | 稠密 | 25.0 | 6.2 | 25.85 | 25.71 | 78.6 | 77.4 |
| 128 | 7 | 稀疏 | 7.4 | 6.2 | 25.76 | 25.71 | 79.6 | 77.4 |
| 256 | 23 | 稠密 | 75.0 | 6.2 | 22.69 | 22.39 | 123.0 | 123.8 |
| 256 | 23 | 稀疏 | 17.3 | 6.2 | 22.46 | 22.39 | 125.7 | 123.8 |
| 256 | 7 | 稠密 | 25.0 | 6.2 | 22.46 | 22.39 | 121.2 | 123.8 |
| 256 | 7 | 稀疏 | 7.4 | 6.2 | 22.44 | 22.39 | 130.9 | 123.8 |
| 768 | 23 | 稠密 | 75.0 | 6.2 | 11.63 | 11.38 | 168.0 | 172.9 |
| 768 | 23 | 稀疏 | 17.3 | 6.2 | 11.42 | 11.38 | 168.9 | 172.9 |
| 768 | 7 | 稠密 | 25.0 | 6.2 | 11.43 | 11.38 | 166.9 | 172.9 |
| 768 | 7 | 稀疏 | 7.4 | 6.2 | 11.40 | 11.38 | 173.7 | 172.9 |
| 1500 | 23 | 稠密 | 75.0 | 6.2 | 0.07 | 0.04 | 586.7 | 643.8 |
| 1500 | 23 | 稀疏 | 17.3 | 6.2 | 0.04 | 0.04 | 629.6 | 643.8 |
| 1500 | 7 | 稠密 | 25.0 | 6.2 | 0.04 | 0.04 | 625.0 | 643.8 |
| 1500 | 7 | 稀疏 | 7.4 | 6.2 | 0.04 | 0.04 | 639.5 | 643.8 |

- noise5 在所有可编配置中每帧都有 5 个对象约简，全部写单带：一路非零行，四路零行。约简后的 dry 与流的带数和码率无关。逐帧入口下，一个数据点细量化为 6.2 字节，粗量化为 5.0 字节；两个数据点为 15.6 和 13.1 字节。不约简时 23 带稠密矩阵为 75.0、73.7、153.1 和 150.6 字节。
- 稀疏矩阵原本已省去零行。逐帧入口、一个数据点时，约简后的 dry 与稠密矩阵相同：单带零行在 I 帧只占 1 位，四行只省 4 位，不用掩码。两个数据点时，I 帧第二个数据点的零行另占 `diff_type` 和 1 位码字，四行共省 12 位，仍用掩码，细量化的 dry 由 35.3 降到 8.0 字节。N = 24 三项合用时，依赖帧的单带零行连同 `diff_type` 占 2 位，四行省 8 位，也用掩码。23 带细量化一个数据点的 dry 由 15.0 降到 1.5 字节，两个数据点由 30.0 降到 2.8 字节。
- 平均偏移随 dry 减少而降低，最多降 0.93 级（128 kbps、23 带细量化稠密矩阵、两个数据点、N = 24 三项合用）。一个数据点的 23 带细量化稠密矩阵，在 128、256、768 kbps 下逐帧入口分别降 0.45、0.30、0.25 级。1500 kbps 下偏移原本接近 0，省下的位数多由填充吸收：23 带细量化稠密矩阵的填充在逐帧入口下从 586.7 升到 643.8 字节，两个数据点从 536.5 升到 633.1 字节。偏移降低时核心多用位数，填充也可能减少，例如 768 kbps 的 N = 24 三项合用从 171.5 降到 167.5 字节。
- noise15 的对象大多与其他对象共用核心声道，各行逐带变化，很少能约简。细量化的每组都只约简 15 个对象帧，另行逐帧抽查的三组都在末帧：该帧的参数窗与 QMF 历史都在输入之后，15 个对象全为零行。稠密矩阵的 dry 因此每帧少 0.5–4.2 字节，平均偏移不变。
- 粗量化的相邻参数带更常取同一级，noise15 约简得更多。一个数据点时，128 kbps 下 7 带的逐帧入口约简 149 个对象帧，23 带约简 58 个；两个数据点时都只有 15 或 16 个。dry 每帧至多少 4.3 字节，平均偏移至多降 0.04 级。
- dry 只计码字。稀疏矩阵下全零对象写 23 带稀疏矩阵与写单带稠密矩阵都是 5 位，写帧器取单带，5 位从掩码移到码字。noise15 末帧的 15 个对象因此使稀疏矩阵的 dry 每帧多 0.1 字节，帧长不变，填充相同。
- 约简逐帧取舍。带数改变的对象在下一帧不能对上一帧做时间差分，开启时间差分时下一帧可能变长。noise15 的 7 带粗量化稀疏矩阵在 N = 24 三项合用时，128、256、768 kbps 的 dry 每帧多 0.1–0.4 字节，偏移相同而填充减少。128 kbps 的稠密矩阵 dry 少 0.7 字节，但有一帧的偏移升 1 级，平均偏移从 26.34 升到 26.35。
- 12 组配置超出帧预算，约简与否报告的首个出错帧和字节数都相同：noise15 两个数据点的 23 带在 128 kbps 下首帧至少需要 1349（细量化）、936（粗量化）字节，预算为 682 字节；256 kbps 细量化的第 96 帧至少需要 1370 字节，预算为 1365 字节。
- 所有场景的增益均为 0 dB，`M3Record::gain_deviations` 为空。

## 复跑

从仓库根目录运行。`M8_REV` 选定编码器提交，计量器使用当前目录中的 `measure.rs`。可选的 `SEEK_DRIVER` 指向链接 ICLForge 的 M6 seek 驱动，给出时补测核心字节数，需与 Rust 程序在同一台机器运行。[驱动源码和构建说明](../m6-acceptance-863bd0f/README.md)

```sh
M8_REV=2a9f23e
M8_TARGET="$(cargo metadata --locked --no-deps --format-version 1 | python3 -c 'import json,sys; print(json.load(sys.stdin)["target_directory"])')"
export MACINENCODE_SPEC_TABLES="$M8_TARGET/spec-tables"
python3 tools/gen_spec_tables.py --tables all --out "$MACINENCODE_SPEC_TABLES"
cargo build --locked --release -p libm
cargo build --locked --release --example m1_signals
mkdir -p "$PWD/artifacts"
WORK="$(mktemp -d "$PWD/artifacts/m8-4-bytes.XXXXXX")"
mkdir "$WORK/signals" "$WORK/source"
"$M8_TARGET/release/examples/m1_signals" "$WORK/signals"
python3 docs/verification/m6-rate-probe-1cd980e/probe.py prepare "$WORK/signals" "$WORK/inputs"
git archive "$M8_REV" crates/macinencode-ac4-core/src | tar -x -C "$WORK/source"
rustc --edition 2024 -O --crate-type rlib --crate-name macinencode_ac4_core \
    --cfg 'feature="spec-tables"' --cfg 'feature="ajoc-tables"' \
    --extern libm="$M8_TARGET/release/liblibm.rlib" -L dependency="$M8_TARGET/release/deps" \
    "$WORK/source/crates/macinencode-ac4-core/src/lib.rs" -o "$WORK/libmacinencode_ac4_core.rlib"
rustc --edition 2024 -O docs/verification/m8-4-bytes-2a9f23e/measure.rs \
    --extern macinencode_ac4_core="$WORK/libmacinencode_ac4_core.rlib" -L dependency="$M8_TARGET/release/deps" -o "$WORK/measure"
"$WORK/measure" "$WORK/inputs" ${SEEK_DRIVER:+"$SEEK_DRIVER"} > "$WORK/results.csv"
```

不给 `SEEK_DRIVER` 时，`results.csv` 的 SHA-256 为 `e0878f98a1ed0b22d112750537c9d11c8060676daaa85ba06cc92522f0974d33`。
