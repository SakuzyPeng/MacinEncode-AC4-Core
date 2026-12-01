# M7-2 字节统计

编码器为提交 `9651b5e` 的库，Rust 1.98.0，在 Linux x86_64 上以 release 构建。原始偏移、dry 和填充数据来自该次运行。随后在 macOS arm64 上用同一提交重编全部 50 组，逐项核对原数据，并用 ICLForge 补测各正例的核心字节数。[逐项结果](results.json)

## 输入与写法

输入为 M6 码率探针的 noise15 和 noise5：由 `m1_signals` 的粉噪按 [`probe.py prepare`](../m6-rate-probe-1cd980e/probe.py) 生成，每路 196608 个采样，98 帧。编码用动态核心 SIMPLE、比例因子上限 160、23 带稠密矩阵、全对象存在，只改变 `M3Config::dependency`：

| 标签 | 写法 |
| --- | --- |
| none | 缺省，每帧请求入口 |
| n24 | I 帧候选间隔 24 帧（约 1.02 秒） |
| n24+td | 另开时间差分 |
| n24+reuse | 另开 OAMD 复用 |
| n24+td+reuse | 三者合用 |

两个场景都没有元数据事件，N = 24 时实际入口为第 0、24、48、72、96 帧。逐帧入口的 noise15 与 [ADR-0012 探针](../m7-parameter-bands-d77e186/results.json)登记的 23 带结果相同：128 kbps 下 dry 409.2 字节、填充 23.2 字节、平均偏移 30.56。

## 结果

下表给出 noise15 的每帧平均值。核心按 ICLForge 逐帧读到的 `b_some_signals_inactive` 起点至 `b_dmx_timing` 起点计量，dry 和填充也以字节计。

| 码率（kbps） | 写法 | 平均偏移 | 核心 | dry | 填充 |
| ---: | --- | ---: | ---: | ---: | ---: |
| 128 | none | 30.56 | 124.7 | 409.2 | 23.2 |
| 128 | n24 | 30.78 | 116.6 | 408.7 | 22.3 |
| 128 | n24+td | 30.48 | 128.1 | 394.2 | 25.3 |
| 128 | n24+reuse | 29.31 | 186.6 | 412.4 | 40.6 |
| 128 | n24+td+reuse | 29.06 | 202.0 | 398.3 | 39.4 |
| 256 | none | 24.80 | 698.7 | 437.9 | 102.2 |
| 256 | n24+td+reuse | 24.32 | 786.9 | 428.3 | 106.2 |
| 768 | none | 13.68 | 3303.4 | 515.4 | 150.6 |
| 768 | n24+td+reuse | 13.31 | 3396.0 | 499.6 | 156.4 |
| 1500 | none | 0.96 | 6995.0 | 527.6 | 350.8 |
| 1500 | n24+td+reuse | 0.68 | 7093.1 | 510.2 | 352.7 |

- 只设间隔时，依赖帧中 20 个对象的 OAMD 首块各多写 4 个复用和差分标志，每帧多 10 字节，128 kbps 的平均偏移升 0.22 级。
- 时间差分使 128 kbps 的 dry 减少 3.7%，与 ADR-0012 探针只把第 0 帧作 I 帧时估算的 393.2 字节相近。256、768、1500 kbps 分别减少 3.2%、3.3%、3.3%。
- OAMD 复用在无事件的依赖帧中省去两份 OAMD 的全部块。128 kbps 的平均偏移降 1.25 级，但省下的字节有一部分成为帧尾填充，填充从 23.2 增至 40.6 字节。核心比例因子统一偏移的步长较粗，详见 ADR-0011 的逐声道余量细化。
- 三者合用时，128、256、768、1500 kbps 的平均偏移分别降 1.50、0.48、0.37、0.28 级。

noise5 的五个对象各独占一路核心。各写法的 dry 都是 75.0 字节，时间差分不省位，与探针的估算相同。OAMD 复用使 128 kbps 的平均偏移从 26.16 降到 25.91。

两个场景的固定量化都在某帧超出 8192 字节的子流上限，与 ADR-0012 的负例相同。noise5 首个超限帧在逐帧入口时为 8322 字节，只设间隔时为 8327 字节，再开 OAMD 复用后为 8278 字节，仍然超限。

## 复跑

从仓库根目录运行。`M7_REV` 选定编码器提交，计量器使用当前目录中的 `measure.rs`。`SEEK_DRIVER` 指向链接 ICLForge 的 M6 seek 驱动，需与 Rust 程序在同一台机器运行。[驱动源码和构建说明](../m6-acceptance-863bd0f/README.md) · [起播修正后的同口径数据](../m7-2-fixes-558bc3d/bytes.csv)

```sh
M7_REV=9651b5e
M7_TARGET="$(cargo metadata --locked --no-deps --format-version 1 | python3 -c 'import json,sys; print(json.load(sys.stdin)["target_directory"])')"
export MACINENCODE_SPEC_TABLES="$M7_TARGET/spec-tables"
python3 tools/gen_spec_tables.py --tables all --out "$MACINENCODE_SPEC_TABLES"
cargo build --locked --release -p libm
cargo build --locked --release --example m1_signals
mkdir -p "$PWD/artifacts"
WORK="$(mktemp -d "$PWD/artifacts/m7-2-bytes.XXXXXX")"
mkdir "$WORK/signals" "$WORK/source"
"$M7_TARGET/release/examples/m1_signals" "$WORK/signals"
python3 docs/verification/m6-rate-probe-1cd980e/probe.py prepare "$WORK/signals" "$WORK/inputs"
git archive "$M7_REV" crates/macinencode-ac4-core/src | tar -x -C "$WORK/source"
rustc --edition 2024 -O --crate-type rlib --crate-name macinencode_ac4_core \
    --cfg 'feature="spec-tables"' --cfg 'feature="ajoc-tables"' \
    --extern libm="$M7_TARGET/release/liblibm.rlib" -L dependency="$M7_TARGET/release/deps" \
    "$WORK/source/crates/macinencode-ac4-core/src/lib.rs" -o "$WORK/libmacinencode_ac4_core.rlib"
rustc --edition 2024 -O docs/verification/m7-2-bytes-9651b5e/measure.rs \
    --extern macinencode_ac4_core="$WORK/libmacinencode_ac4_core.rlib" -L dependency="$M7_TARGET/release/deps" -o "$WORK/measure"
"$WORK/measure" "$WORK/inputs" "$SEEK_DRIVER" > "$WORK/results.csv"
```
