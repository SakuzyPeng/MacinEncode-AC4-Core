# M8 评审修正的播放复核

在 macOS arm64 上用 Rust 1.98.0 构建 release 例程。本次复核覆盖 SIMPLE 动态五点核心、固定量化、无 LFE、48 kHz 单声道 PCM16 输入。编码上限为 160。[测试程序](check.py) 生成输入并运行正式例程。[逐项结果](results.json) 记录 DRP 版本、编码器与 ICLForge 探针哈希、各封装各模式的非零 PCM16 值数目。M8 各 ADR 的其他验收项目仍待完成。

## 等级 7 与等级 4

17、18、19、20 个对象各输入 34816 个有声采样，第 i 路为 375 + 187.5 × i Hz 的正弦，依次循环分布到五个锚点。DRP 4.3.0.19350 按仓库既有的 48 kHz 5.1 PCM16 设置渲染 AC41 和 MP4。常规模式沿用播放器缺省的核心开关和输出复杂度，另外两种模式显式选择核心和对象输出。各次播放均核对流尾、错误日志、输出时长及六路合计的非零值数目。

| 全带对象数 | md_compat | DRP 常规 | DRP 核心 | DRP 对象 |
| --- | --- | --- | --- | --- |
| 17 | 缺省 3 | 有声 | 有声 | 有声 |
| 18、19、20 | 缺省 7 | 全静音 | 全静音 | 全静音 |
| 18、19、20 | 显式 4 | 全静音 | 有声 | 有声 |

两种封装的有声判定一致。17 对象取缺省等级 3，作为核心和对象模式的有声对照。ICLForge 解出的每个对象在稳态窗口均有信号，18、19、20 个对象各自的两种等级输出逐样本相同。编码器继续按表 55 选择最低等级，保留值 4 供显式对照。例程提示上述 DRP 播放限制。

## 静音源对其他对象的影响

两个独立白噪对象共用中置，第三个对象位于右后，增益一直为 −∞，其增益前 PCM 分别取零或白噪。编码器写 7 带稀疏矩阵；基线只写 dry，对照另写一路去相关器。保持元数据不变，只更换第三路输入，比较 ICLForge 解出的两个有声对象的完整 PCM；对象间相关系数取解码采样区间 `[8000, 30000)`。

修正前，将第三路换成白噪会使 wet 对照的相关系数从 0.021 升到 0.991。修正后两份 wet 对照的有声对象 PCM 逐样本相同，相关系数均为 0.021。只写 dry 时为 0.996。

## 复跑

从仓库根目录运行，使用本地规范文件、NumPy、SoundFile 和 PATH 上的 DRP。`FORGE_PROBE` 指向已有的 [M6 对象 PCM 驱动](../m6-acceptance-863bd0f/README.md)。中间媒体写在工作目录的临时子目录，结束后自动移除。

```sh
python3 tools/gen_spec_tables.py --tables all
export MACINENCODE_SPEC_TABLES="$(cd "${CARGO_TARGET_DIR:-target}/spec-tables" && pwd)"
cargo build --locked --release --all-features --example m3_encode
TARGET="$(cargo metadata --locked --no-deps --format-version 1 | python3 -c 'import json,sys; print(json.load(sys.stdin)["target_directory"])')"
mkdir -p artifacts
WORK="$(mktemp -d "$PWD/artifacts/m8-review.XXXXXX")"
python3 docs/verification/m8-review-fixes/check.py "$TARGET/release/examples/m3_encode" "$FORGE_PROBE" "$WORK" > "$WORK/results.json"
```
