# M8-6 字节统计

编码器为提交 `df1b989` 的库，Rust 1.98.0，在 Linux x86_64 上以 release 构建。计量器把各组设置分给多个线程编码，按固定顺序输出，结果与线程数无关。`md_compat`、偏移、dry、填充和帧长均来自该次运行，核心字节数留空，需在链接 ICLForge 的机器上补测。[逐项结果](results.csv)

## 输入与写法

noise15 沿用 [M8-1 字节统计](../m8-1-bytes-ce2a3a5/README.md)：M6 码率探针的 15 个粉噪对象，每路 196608 个采样，98 帧，增益均为 0 dB。按 ADR-0018 第 6 条，在其后补 5 个对象：

- 第 j 个（j 从 0 起）把 `pink-0.wav` 循环左移 6553 + 13107j 个采样，落在 noise15 各对象的移位之间。
- 五个位置依次为 (−15/31, −1)、(15/31, −1)、(−1, −15/31)、(1, −15/31) 和 (0, 15/31)，都是标准精度网格上 noise15 未用的点。
- 库内测试的 `pink_objects_twenty` 用同一构造。

N 个对象的场景取这 20 个对象的前 N 个，N 为 15–20。带 LFE 时另加 M6 探针的 `lfe-60.wav`，即峰值 0.1 的 60 Hz 正弦。编码用动态核心 SIMPLE、比例因子上限 160、稠密矩阵、细量化、一个数据点、全部对象存在、不写去相关器、不平滑，`md_compat` 取缺省值。在 128、256、768 和 1500 kbps 的恒定码率下比较以下写法的全部组合，共 192 组：

| 标签 | 写法 |
| --- | --- |
| 15–20 | 上混对象数 |
| false、true | 有无 LFE |
| 23、7 | 参数带数 |
| none | 缺省，每帧请求入口 |
| n24+td+reuse | I 帧候选间隔 24 帧，开启时间差分和 OAMD 复用 |

恒定码率超出帧预算时，`error` 列记下首个出错帧的报告，其余列留空。dry 为 `M3Record::dry_bits` 之和除以 8，只计码字和各行的 `diff_type`。`payload_bytes` 为实际帧长减去填充，即未填充的 raw 帧长。

15 个对象、无 LFE 的 16 行与 [M8-5 字节统计](../m8-5-bytes-cbfacab/results.csv)中 noise15、不平滑、细量化、一个数据点、不写去相关器的同配置结果逐列相同。

## 结果

无 LFE、每帧请求入口时的每帧平均值。dry 单位为字节，列标中的数字为对象数，— 表示超出帧预算：

| 码率（kbps） | 带数 | dry 15 | dry 16 | dry 17 | dry 18 | dry 19 | dry 20 | 偏移 15 | 偏移 17 | 偏移 20 |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 128 | 23 | 409.2 | 429.8 | 450.1 | — | — | — | 30.56 | 32.04 | — |
| 128 | 7 | 138.2 | 145.7 | 153.4 | 160.6 | 167.6 | 174.2 | 27.24 | 27.32 | 27.37 |
| 256 | 23 | 437.9 | 463.0 | 486.6 | 510.4 | 533.9 | 555.7 | 24.80 | 25.06 | 25.24 |
| 256 | 7 | 146.6 | 155.0 | 163.7 | 171.9 | 179.7 | 187.7 | 23.40 | 23.41 | 23.34 |
| 768 | 23 | 515.4 | 547.9 | 581.0 | 614.0 | 644.7 | 673.1 | 13.68 | 13.96 | 14.12 |
| 768 | 7 | 156.8 | 166.1 | 176.0 | 185.7 | 195.1 | 202.8 | 12.27 | 12.32 | 12.20 |
| 1500 | 23 | 527.6 | 562.8 | 597.8 | 630.2 | 662.4 | 690.2 | 0.96 | 0.97 | 1.03 |
| 1500 | 7 | 157.6 | 167.4 | 177.7 | 187.2 | 196.3 | 204.4 | 0.36 | 0.31 | 0.23 |

- **md_compat。** 178 组可编配置的 `M3Record::md_compat` 都是缺省值：15 个对象为 1，16、17 个为 3，18–20 个为 7。各帧 TOC 与记录相同，由库内测试逐帧核对。
- **dry。** 所有配置的 dry 都随对象数逐个增加。每补入一个对象，23 带的 dry 每帧多 20.3–35.2 字节，7 带多 6.4–10.3 字节。20 个对象的 dry 是 15 个时的 1.27–1.31 倍（23 带）和 1.26–1.30 倍（7 带），都低于对象数之比 1.33。例如 768 kbps 23 带每个对象平均从 34.36 降到 33.66 字节。
- **偏移。** 23 带时，20 个对象的平均偏移比 15 个时高 0.07–0.44 级；128 kbps 无 LFE 时，17 个对象比 15 个时高 1.48 级。7 带时，16–20 个对象相对 15 个的偏移变化为 −0.15 至 +0.24 级。偏移还取决于核心：补入的对象也改变五路下混，核心字节数需补测后才能拆分。1500 kbps 下偏移原本接近 0，7 带时提高偏移的帧随对象增加从 18–27 帧降到 9–24 帧。
- **超出预算。** 14 组超出帧预算，都是 128 kbps 的 23 带，都在没有前值的首帧出错，两种跨帧写法报告的字节数相同。无 LFE 时 18、19、20 个对象分别至少需要 712、745、764 字节；有 LFE 时 17、18、19、20 个对象分别需要 708、743、775、794 字节，预算为 682 字节。同码率的 7 带可编至 20 个对象，有无 LFE 都可编。
- **LFE。** 加入 LFE 后，同配置的 dry 变化为 −1.4 至 0.0 字节，平均偏移升高 0.00–0.56 级。LFE 本身占用帧预算，核心随之放粗，共用核心声道的对象 dry 按新的核心误差重算。
- **跨帧写法。** N = 24 三项合用时，23 带的 dry 为逐帧入口的 96.7–98.0%，7 带为 92.7–94.7%。各组都是 98 帧，三项合用时 I 帧为 6 帧。
- 所有场景的增益均为 0 dB，`M3Record::gain_deviations` 为空。恒定码率下帧长都补足预算，128、256、768 和 1500 kbps 每帧平均分别为 682.7、1365.3、4096.0 和 8000.0 字节。

## 复跑

从仓库根目录运行。`M8_REV` 选定编码器提交，计量器使用当前目录中的 `measure.rs`。可选的 `SEEK_DRIVER` 指向链接 ICLForge 的 M6 seek 驱动，给出时补测核心字节数，需与 Rust 程序在同一台机器运行。[驱动源码和构建说明](../m6-acceptance-863bd0f/README.md)

```sh
M8_REV=df1b989
M8_TARGET="$(cargo metadata --locked --no-deps --format-version 1 | python3 -c 'import json,sys; print(json.load(sys.stdin)["target_directory"])')"
export MACINENCODE_SPEC_TABLES="$M8_TARGET/spec-tables"
python3 tools/gen_spec_tables.py --tables all --out "$MACINENCODE_SPEC_TABLES"
cargo build --locked --release -p libm
cargo build --locked --release --example m1_signals
mkdir -p "$PWD/artifacts"
WORK="$(mktemp -d "$PWD/artifacts/m8-6-bytes.XXXXXX")"
mkdir "$WORK/signals" "$WORK/source"
"$M8_TARGET/release/examples/m1_signals" "$WORK/signals"
python3 docs/verification/m6-rate-probe-1cd980e/probe.py prepare "$WORK/signals" "$WORK/inputs"
git archive "$M8_REV" crates/macinencode-ac4-core/src | tar -x -C "$WORK/source"
rustc --edition 2024 -O --crate-type rlib --crate-name macinencode_ac4_core \
    --cfg 'feature="spec-tables"' --cfg 'feature="ajoc-tables"' \
    --extern libm="$M8_TARGET/release/liblibm.rlib" -L dependency="$M8_TARGET/release/deps" \
    "$WORK/source/crates/macinencode-ac4-core/src/lib.rs" -o "$WORK/libmacinencode_ac4_core.rlib"
rustc --edition 2024 -O docs/verification/m8-6-bytes-df1b989/measure.rs \
    --extern macinencode_ac4_core="$WORK/libmacinencode_ac4_core.rlib" -L dependency="$M8_TARGET/release/deps" -o "$WORK/measure"
"$WORK/measure" "$WORK/inputs" ${SEEK_DRIVER:+"$SEEK_DRIVER"} > "$WORK/results.csv"
```

不给 `SEEK_DRIVER` 时，`results.csv` 的 SHA-256 为 `3a272bb437c03b993a613f52f464cdca7209df465d1b725c7822a57a02e70008`。在 4 核上运行约 4.5 分钟。
