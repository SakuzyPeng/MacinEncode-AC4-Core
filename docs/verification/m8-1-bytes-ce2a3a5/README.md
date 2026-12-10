# M8-1 字节统计

编码器为提交 `ce2a3a5` 的库，Rust 1.98.0，在 Linux x86_64 上以 release 构建。偏移、dry、填充和帧长均来自该次运行，核心字节数留空，需在链接 ICLForge 的机器上补测。[逐项结果](results.csv)

## 输入与写法

输入沿用 [M7-2 字节统计](../m7-2-bytes-9651b5e/README.md)：M6 码率探针的 noise15 和 noise5，每路 196608 个采样，98 帧。编码用动态核心 SIMPLE、比例因子上限 160、23 带稠密矩阵、全对象存在，比较两种 dry 量化方式和两种跨帧写法：

| 标签 | 写法 |
| --- | --- |
| none | 缺省，每帧请求入口 |
| n24+td+reuse | I 帧候选间隔 24 帧，开启时间差分和 OAMD 复用 |
| fine | `AjocQuantization::Fine`，缺省 |
| coarse | `AjocQuantization::Coarse`，ADR-0013 M8-1 |

细量化的各行与 ADR-0012 探针和 [M7-2 修正复测](../m7-2-fixes-558bc3d/bytes.csv)的同配置结果相同，例如 noise15 在 128 kbps 下逐帧入口为平均偏移 30.56、dry 409.2 字节、填充 23.2 字节，N = 24 三项合用为 29.17、397.9、40.3。

## 结果

noise15 的每帧平均值。dry 为 `M3Record::dry_bits` 之和除以 8，填充为 `fill_area` 的字节数。

| 码率（kbps） | 跨帧写法 | 量化 | 平均偏移 | dry | 填充 |
| ---: | --- | --- | ---: | ---: | ---: |
| 128 | none | fine | 30.56 | 409.2 | 23.2 |
| 128 | none | coarse | 28.54 | 280.0 | 41.4 |
| 128 | n24+td+reuse | fine | 29.17 | 397.9 | 40.3 |
| 128 | n24+td+reuse | coarse | 27.68 | 276.6 | 50.2 |
| 256 | none | fine | 24.80 | 437.9 | 102.2 |
| 256 | none | coarse | 24.10 | 297.2 | 114.3 |
| 256 | n24+td+reuse | fine | 24.34 | 428.2 | 104.2 |
| 256 | n24+td+reuse | coarse | 23.73 | 293.3 | 122.3 |
| 768 | none | fine | 13.68 | 515.4 | 150.6 |
| 768 | none | coarse | 13.07 | 349.6 | 165.7 |
| 768 | n24+td+reuse | fine | 13.35 | 499.5 | 160.6 |
| 768 | n24+td+reuse | coarse | 12.74 | 341.0 | 169.6 |
| 1500 | none | fine | 0.96 | 527.6 | 350.8 |
| 1500 | none | coarse | 0.57 | 355.4 | 383.6 |
| 1500 | n24+td+reuse | fine | 0.70 | 510.1 | 353.9 |
| 1500 | n24+td+reuse | coarse | 0.45 | 345.8 | 425.8 |

- 粗量化使 noise15 的 dry 在四档码率下减少 31.6%–32.6%。128 kbps 的平均偏移降 2.02 级，256、768、1500 kbps 分别降 0.70、0.61、0.39 级。
- N = 24 三项合用时，粗量化相对同写法的细量化使 dry 减少 30.5%–32.2%，128 kbps 的平均偏移降 1.49 级。相对细量化逐帧入口，两者合用使 128 kbps 的平均偏移共降 2.88 级。
- 粗量化下时间差分省得较少：128 kbps 的 dry 从 280.0 降到 276.6 字节，细量化从 409.2 降到 397.9 字节。
- 省下的字节一部分成为帧尾填充。128 kbps 的填充从 23.2 增至 41.4 字节，1500 kbps 从 350.8 增至 383.6 字节。

noise5 的五个对象各独占一路核心，增益 0 dB，系数 1/(1 + λ) 的最近级在两种量化下相同（细量化第 60 级，粗量化第 30 级）。每帧只少 5 个 F0 码字的长度差，dry 从 75.0 降到 73.7 字节；开启时间差分后依赖帧各行只写 DT(0)，为 74.9 字节。各档平均偏移变化不超过 0.02 级。

两个场景的固定量化仍在某帧超出 8192 字节的子流上限：noise15 首个超限帧由 8440 字节降至 8237 字节，noise5 由 8322 降至 8321 字节，N = 24 三项合用时两种量化都是 8278 字节。所有场景的增益均为 0 dB，`M3Record::gain_deviations` 为空。

## 复跑

从仓库根目录运行。`M8_REV` 选定编码器提交，计量器使用当前目录中的 `measure.rs`。可选的 `SEEK_DRIVER` 指向链接 ICLForge 的 M6 seek 驱动，给出时补测核心字节数，需与 Rust 程序在同一台机器运行。[驱动源码和构建说明](../m6-acceptance-863bd0f/README.md)

```sh
M8_REV=ce2a3a5
M8_TARGET="$(cargo metadata --locked --no-deps --format-version 1 | python3 -c 'import json,sys; print(json.load(sys.stdin)["target_directory"])')"
export MACINENCODE_SPEC_TABLES="$M8_TARGET/spec-tables"
python3 tools/gen_spec_tables.py --tables all --out "$MACINENCODE_SPEC_TABLES"
cargo build --locked --release -p libm
cargo build --locked --release --example m1_signals
mkdir -p "$PWD/artifacts"
WORK="$(mktemp -d "$PWD/artifacts/m8-1-bytes.XXXXXX")"
mkdir "$WORK/signals" "$WORK/source"
"$M8_TARGET/release/examples/m1_signals" "$WORK/signals"
python3 docs/verification/m6-rate-probe-1cd980e/probe.py prepare "$WORK/signals" "$WORK/inputs"
git archive "$M8_REV" crates/macinencode-ac4-core/src | tar -x -C "$WORK/source"
rustc --edition 2024 -O --crate-type rlib --crate-name macinencode_ac4_core \
    --cfg 'feature="spec-tables"' --cfg 'feature="ajoc-tables"' \
    --extern libm="$M8_TARGET/release/liblibm.rlib" -L dependency="$M8_TARGET/release/deps" \
    "$WORK/source/crates/macinencode-ac4-core/src/lib.rs" -o "$WORK/libmacinencode_ac4_core.rlib"
rustc --edition 2024 -O docs/verification/m8-1-bytes-ce2a3a5/measure.rs \
    --extern macinencode_ac4_core="$WORK/libmacinencode_ac4_core.rlib" -L dependency="$M8_TARGET/release/deps" -o "$WORK/measure"
"$WORK/measure" "$WORK/inputs" ${SEEK_DRIVER:+"$SEEK_DRIVER"} > "$WORK/results.csv"
```

不给 `SEEK_DRIVER` 时，`results.csv` 的 SHA-256 为 `0b79402001e1de0009a7b84dc5b881fb4253730c5d2b785ea85cdb42f23797cc`。
