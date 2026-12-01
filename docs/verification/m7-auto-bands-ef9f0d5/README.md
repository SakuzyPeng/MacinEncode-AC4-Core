# 自动选带复现

编码器为提交 `ef9f0d5`，Rust 1.98.0，在 Linux x86_64 上构建 release 例程，SHA-256 为 `5a7dadb43d55d1429b1bd2beeb27140aeb8096663e193db4d5d402273d1d5c8c`。本记录只核对自动选带与已登记的显式写法逐字节相同，不代替 ADR-0012 第 7 条的实解验收。

## 范围

从 M7-1 验收的 CBR 正例中取 23 条，均用比例因子上限 160 和 `--bands auto` 重编：

- noise15：两种核心，有无 LFE，128、256、768 kbps；SIMPLE 另加 1500 kbps。
- noise5：SIMPLE，128、256、768、1500 kbps。
- 共享环绕双对象：两种核心，128、256、768 kbps。

128 kbps、无 LFE 的 5 条属于登记档位，与 [`m7-1-b07e7f2`](../m7-1-b07e7f2/README.md) 登记的显式 7 带码流比较，其余 18 条与显式 23 带码流比较。AC41 和 MP4 的 SHA-256 均须相同。摘要须注明 `automatic, accepted tier` 或 `automatic, no accepted tier`，报告的 dry 字节数须等于登记的 dry 总位数向上取整。23 条均通过。[逐流结果](results.json)

本机没有 SoundFile。noise15、noise5 取自 M6 的粉噪输出，共享环绕双对象按 `cases.py` 的公式用 NumPy 与标准库 `wave` 重新生成。26 个粉噪输入、3 个共享输入及各自的场景文件，均与 M7-1 的输入清单逐字节相同。

## 复跑

从仓库根目录运行。`M7_WORK/inputs` 使用 M7-1 验收中 `cases.py prepare` 的输出。脚本会在 `artifacts/` 下为每轮创建新目录，打印路径，并将逐流结果写入其中的 `results.json`。也可用第三个参数指定尚未创建的输出目录。[M7-1 输入准备](../m7-1-b07e7f2/README.md#复跑)

```sh
M7_TARGET="$(cargo metadata --locked --no-deps --format-version 1 | python3 -c 'import json,sys; print(json.load(sys.stdin)["target_directory"])')"
export MACINENCODE_SPEC_TABLES="$M7_TARGET/spec-tables"
python3 tools/gen_spec_tables.py --tables all --out "$MACINENCODE_SPEC_TABLES"
cargo build --locked --release --all-features --example m3_encode
python3 docs/verification/m7-auto-bands-ef9f0d5/reproduce.py "$M7_TARGET/release/examples/m3_encode" "$M7_WORK/inputs"
```
