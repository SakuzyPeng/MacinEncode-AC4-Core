# M7-2 字节统计

编码器为提交 `9651b5e` 的库，Rust 1.98.0，在 Linux x86_64 上以 release 构建。本记录只按 ADR-0012 探针的口径统计编码端的字节，不代替第 7 条的实解验收。[逐项结果](results.json)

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

noise15 每帧平均值，dry 与填充以字节计：

| 码率（kbps） | 写法 | 平均偏移 | dry | 填充 |
| ---: | --- | ---: | ---: | ---: |
| 128 | none | 30.56 | 409.2 | 23.2 |
| 128 | n24 | 30.78 | 408.7 | 22.3 |
| 128 | n24+td | 30.48 | 394.2 | 25.3 |
| 128 | n24+reuse | 29.31 | 412.4 | 40.6 |
| 128 | n24+td+reuse | 29.06 | 398.3 | 39.4 |
| 256 | none | 24.80 | 437.9 | 102.2 |
| 256 | n24+td+reuse | 24.32 | 428.3 | 106.2 |
| 768 | none | 13.68 | 515.4 | 150.6 |
| 768 | n24+td+reuse | 13.31 | 499.6 | 156.4 |
| 1500 | none | 0.96 | 527.6 | 350.8 |
| 1500 | n24+td+reuse | 0.68 | 510.2 | 352.7 |

- 只设间隔时，依赖帧中 20 个对象的 OAMD 首块各多写 4 个复用和差分标志，每帧多 10 字节，128 kbps 的平均偏移升 0.22 级。
- 时间差分使 128 kbps 的 dry 减少 3.7%，与 ADR-0012 探针只把第 0 帧作 I 帧时估算的 393.2 字节相近。256、768、1500 kbps 分别减少 3.2%、3.3%、3.3%。
- OAMD 复用在无事件的依赖帧中省去两份 OAMD 的全部块。128 kbps 的平均偏移降 1.25 级，但省下的字节有一部分成为帧尾填充，填充从 23.2 增至 40.6 字节。核心比例因子统一偏移的步长较粗，详见 ADR-0011 的逐声道余量细化。
- 三者合用时，128、256、768、1500 kbps 的平均偏移分别降 1.50、0.48、0.37、0.28 级。

noise5 的五个对象各独占一路核心。各写法的 dry 都是 75.0 字节，时间差分不省位，与探针的估算相同。OAMD 复用使 128 kbps 的平均偏移从 26.16 降到 25.91。

两个场景的固定量化都在某帧超出 8192 字节的子流上限，与 ADR-0012 的负例相同。noise5 首个超限帧在逐帧入口时为 8322 字节，只设间隔时为 8327 字节，再开 OAMD 复用后为 8278 字节，仍然超限。

## 复跑

从仓库根目录运行，约需 5 分钟。`measure.rs` 只调用公开 API，由临时 Cargo 项目按路径依赖本仓库的 crate，输出 CSV。

```sh
M7_TARGET="$(cargo metadata --locked --no-deps --format-version 1 | python3 -c 'import json,sys; print(json.load(sys.stdin)["target_directory"])')"
export MACINENCODE_SPEC_TABLES="$M7_TARGET/spec-tables"
python3 tools/gen_spec_tables.py --tables all --out "$MACINENCODE_SPEC_TABLES"
cargo build --locked --release --example m1_signals
mkdir -p "$PWD/artifacts"
WORK="$(mktemp -d "$PWD/artifacts/m7-2-bytes.XXXXXX")"
mkdir "$WORK/signals" "$WORK/measure" "$WORK/measure/src"
"$M7_TARGET/release/examples/m1_signals" "$WORK/signals"
python3 docs/verification/m6-rate-probe-1cd980e/probe.py prepare "$WORK/signals" "$WORK/inputs"
cp docs/verification/m7-2-bytes-9651b5e/measure.rs "$WORK/measure/src/main.rs"
printf '[package]\nname = "m7probe"\nversion = "0.1.0"\nedition = "2024"\npublish = false\n\n[dependencies]\nmacinencode-ac4-core = { path = "%s", features = ["spec-tables", "ajoc-tables"] }\n\n[workspace]\n' "$PWD/crates/macinencode-ac4-core" > "$WORK/measure/Cargo.toml"
CARGO_TARGET_DIR="$M7_TARGET" cargo +1.98.0 run --release --manifest-path "$WORK/measure/Cargo.toml" -- "$WORK/inputs" > "$WORK/results.csv"
```
