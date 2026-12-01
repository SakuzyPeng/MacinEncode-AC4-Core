# M2 短片、随机访问与对象语法复核

2026-11-30 在 macOS arm64 复测 MacinEncode `52e031c`、Dolby Reference Player 4.3.0.19350 和 ICLForge `5b4d9cd`。正式编码使用 `m2_encode`。带 LFE、表 95、bed、宽度和位置渐变的码流均为单独构造的实验对照。M2 的公开能力见 [ADR-0004 第 9 条](../../decisions/0004-direct-object-subset.md#决策)。

## DRP 短片可用一帧已编码静音预卷

三个 2049 采样单对象脉冲沿用 ADR-0004 的输入，在 0、2047、2048 各测一次。另用两个固定在左前、右前的独立噪声对象，首尾设置不同标记，长度取 2048、2049、2079、2080，两档量化上限各测一次。11 例均从 MP4 样本表和 AC41 读到相同的 raw 帧。参照为 DRP 默认模式直接播放原 MP4 的六声道 PCM16。

单独编码同配置、同对象初值的静音，取其首个独立帧，分别在原始帧列前放 0、1、2 帧。只重排 TOC 的 `sequence_counter` 并重算 AC41 CRC，保留原片全部音频、元数据及尾帧。让 DRP 渲染完整同步流，再从输出采样 `3392 + 2048 × 预卷帧数` 起取原节目长度。

| 处理方式 | 11 例的实测结果 |
| --- | --- |
| 默认模式直接渲染 AC41 后裁剪 | 全部与参照逐值相同 |
| 显式 `objects` 直接播放 MP4 | 长度均为 `32 × floor(N / 32)`，2049 和 2079 分别少 1 和 31 个采样 |
| 显式 `objects` 渲染原 AC41 后裁剪 | 11 例均有差异，采样 0 脉冲用例最大差为 19661 个 PCM16 单位 |
| 加 1 或 2 帧静音、渲染 AC41 后裁剪 | 两种模式、11 例，六声道均与参照逐值相同 |

对这些固定对象短片，**一帧预卷对应的导出窗口为 `[5440, 5440 + N)`**。例如 2049 采样节目取 `[5440, 7489)`，原节目无需重新编码。直接播放 MP4 的首尾偏差仍可复现。此次只验证了上述静态场景的离线导出。[逐片读数和哈希](short.json) · [复跑脚本](short.py) · [历史独立编码载荷与编辑列表对照](../../decisions/0004-direct-object-subset.md#首脉冲的独立码流对照)

## ICLForge 中途起播的恢复区间

用独立脉冲校准，输入采样 2048 在对象 PCM 的采样 5409 达峰，延迟为 3361。另一组输入由 28929 个 PCM16 噪声采样组成，取单、双对象和上限 136、160 的四种组合。对象 0 从 −6 dB 跨帧渐入 0 dB。双对象时，对象 1 另有增益和位置跳变。每条流 16 帧，TOC 与 MP4 的 `stss` 均将第 3、4 帧标为依赖帧。

对其余 14 个入口逐一新建解码器和 5.1 渲染器。56 次起播的首块均在冷起输出采样 1313 交付，`R = 0`，各对象的绝对位置与增益均符合输入。对第 `k` 帧，节目比较从输入采样 `s = max(0, (k − 1) × 2048)` 开始。将连续输出的 `s + 3361` 与冷起输出的 `s + 3361 − k × 2048` 对齐，逐位比较每个对象和六个混音声道的 float32，直至节目结束。

| 起播帧（从 0 起） | 次数 | 对象本体与混音均与连续解码相同的后缀 |
| --- | ---: | --- |
| 0 | 4 | 从节目首采样起相同 |
| 1、2、5–13 | 44 | 从 `s + 2546` 至 `s + 2560` 之间开始相同，具体起点依入口而异 |
| 14、15 | 8 | 仅余 2305 或 257 个节目采样，最后一个采样仍有差异 |

在这 44 个中途入口，预留一帧（2048 个采样）仍会留下差异，两帧（4096 个采样）已覆盖实测恢复区间。这个数取自上述输入和解码路径。这里的预卷来自节目的前序帧，与短片导出时添加数字静音的用途不同。[逐入口恢复位置](seek.json) · [复跑脚本](seek.py)

## 一个全带对象加 LFE 的计数

`TS103190-2:v1.3.1:6.2.1.11` 的循环把 LFE 放在计数内，表 60 在码值对应数之外加 LFE。6.2.3.2 的音频载荷先读 LFE，再读全带声道元素。6.2.3.3 只给 1、2、3、5 个全带对象分配元素。码值 5 在表 60 中保留，伪代码中的七对象也缺少对应元素。ICLForge 实现选择表 60 的读法。[Part 2 表 60](https://www.etsi.org/deliver/etsi_ts/103100_103199/10319002/01.03.01_60/ts_10319002v010301p.pdf#page=162) · [音频元素分派](https://www.etsi.org/deliver/etsi_ts/103100_103199/10319002/01.03.01_60/ts_10319002v010301p.pdf#page=126) · [ICLForge 对两处条文的解释](https://github.com/iainchesworthlabs/iclforge/blob/5b4d9cd23663458b4d3b84d1666383eca310c957/libs/ac4/ERRATA.md#n_objects_code-and-the-lfe)

用 ICLForge 独立编码 384 kbps SIMPLE、逐帧 I 帧的直接对象载荷。中置对象用 750 Hz 标记，LFE 用 93.75 Hz 标记。设无 LFE 的中置对照，带 LFE 时分别单听中置、单听 LFE、两者同时有声。沿用 ADR-0004 已实解的 TOC 修正，将 `md_compat` 写为 1，给 EMDF primary 写入一个保留字节。三个子流的全部字节保持相同。带 LFE 的每份输入另作一份只将 `n_objects_code` 从 1 改成 2 的计数对照。音频内容始终为一个全带对象和一路独立 LFE。

- **码值 1，`b_lfe = 1`。** ICLForge 输出两个对象，本体 0 为低频，本体 1 为全带。DRP 默认和显式对象模式都能分离两路标记。双路同时有声时，稳态 8192 个采样中，两路基频在 C、LFE 的幅值分别为 3323.42、3317.64 个 PCM16 单位。单听时另一目标声道保持数字零。
- **同一载荷改写码值 2。** 三例 ICLForge 均在第 0 帧拒绝。DRP 两种模式都到达流尾、CRC 正常，稳态六声道却全部为数字零。这项对照仅适用于实际只载一个全带对象的音频。

一个全带对象加 LFE 的互操作结果支持码值 1。七个全带对象装入单个直接子流仍缺少可验收的正例。M2 例程现有的一条音频子流只载一个动态对象，`b_lfe = 0`。[逐声道、逐对象幅值与文件哈希](count.json) · [独立编码驱动](object_probe.cpp) · [TOC 与载荷对照](count.py)

## 表 95 的 2048 与渐变步数

对中置常值本体，在第 5 帧的 `u = 0` 从静音渐入 0 dB，另一对象本体为零。只在该帧改变共享块的时长写法，逐帧核对两路音频、presentation 和其余帧的 OAMD。显式 256 与表索引 3、显式 2002 与表索引 14，在 DRP 两种模式和 ICLForge 上分别得到完全相同的混音。

- ICLForge 对显式值读回 2047，对表索引 15 读回 **2048**。以该对象本体归一化，在第 1024 步测得的增益分别为 0.50024418 和 0.5。两条完整渐变按各自的 `R` 步回放，最大绝对误差分别为 `2.27 × 10⁻⁷` 和 `5.90 × 10⁻⁸`。
- DRP 两种模式都能区分 1983 与 1984。1984、2002、2047 三个显式值的整段输出逐值相同。显式 2047 与表索引 15 相比，每种模式均有 2306 个 PCM16 值不同，最大差 256。由这些渲染输出可以区分两种写法，无法据此给 DRP 指定逐采样的插值步数。

表 95 的索引 15 与 `TS103190-2:v1.3.1:6.3.9.3.8`、TS 103 448 表 2 的上限 2047 仍有文字冲突。公开写帧器继续取 `R ≤ 2047`。`ramps r+1` 以 `R = 2047` 表示 2048 步的用例已有独立读回。[时长与 PCM 差异](ramps.json) · [复跑脚本](ramps.py) · [Part 2 第 6.3.9.3 节及表 95](https://www.etsi.org/deliver/etsi_ts/103100_103199/10319002/01.03.01_60/ts_10319002v010301p.pdf#page=185) · [TS 103 448 表 2](https://www.etsi.org/deliver/etsi_ts/103400_103499/103448/01.01.01_60/ts_103448v010101p.pdf#page=11)

## Bed、尺寸与几何位置过渡

空间对照保留两个音频子流，有声对象使用 750 Hz 三角波，第二对象为数字静音。改变元数据后，ICLForge 输出的两路本体均逐值等于原件。

- **Bed。** 将有声对象从动态中置改为表 64 的中置 bed，用非动态的 `object_info_block`。DRP 两种模式和 ICLForge 的整段 5.1 混音分别与动态中置逐值相同。将同一标记分配给左环绕后，三条路径的稳态信号均只在 Ls。DRP 两种模式的 Ls 均方根分别为 3547.77 和 4098.48 个 PCM16 单位。验证范围是一个直接 bed 的扬声器分配。项目采用声道式 bed 或对象式 bed 仍需按实际输入布局决定。[Part 2 第 6.3.2.10.8 节及表 64](https://www.etsi.org/deliver/etsi_ts/103100_103199/10319002/01.03.01_60/ts_10319002v010301p.pdf#page=163)
- **尺寸。** 第 6.2.8.7 与 6.3.9.8.12–16 给出单值或分 X/Y/Z 的 5 位宽度，步长均为 1/31。逐帧从 ICLForge 的对象更新接口读回了单值 0、15/31、16/31、1，以及三轴全取 16/31 和仅 X 轴取 16/31。这个固定中置场景下，每种写法的 DRP 和 ICLForge 的 5.1 混音都与点声源逐值相同。字段精度已核对，非零宽度的空间呈现仍待独立验收。M2 的输入只提供位置和增益，非零 diffuse 沿用 ADR-0004 第 5 条的边界。[Part 2 宽度字段](https://www.etsi.org/deliver/etsi_ts/103100_103199/10319002/01.03.01_60/ts_10319002v010301p.pdf#page=194)
- **几何过渡。** 另用恒定本体，从左前到右前写一个 `R = 512` 块，或经正前写两个 `R = 256` 块。在 ICLForge 的第 128、256、384 步，实测中置增益单块为 0、0、0，两块为 0.5、1、0.5。DRP 两种模式的过渡窗口中置峰值也由 0 变为 7598。按 TS 103 448 的 5.1 前墙点声源算法推算，匀速几何轨迹在这三处的中置增益为 `sin(π/4)`、1、`sin(3π/4)`，即约 0.7071、1、0.7071。补一个中置目标可恢复中点，但两个四分点仍各低约 3.01 dB。现有位置过渡能力限于跳变。[空间读数](spatial.json) · [受控码流与参考坐标](spatial.py) · [TS 103 448 第 5.2.2 节](https://www.etsi.org/deliver/etsi_ts/103400_103499/103448/01.01.01_60/ts_103448v010101p.pdf#page=21) · [5.1 锚点表 A.3](https://www.etsi.org/deliver/etsi_ts/103400_103499/103448/01.01.01_60/ts_103448v010101p.pdf#page=35)

## 复跑

从仓库根目录执行。使用 Rust 1.98.0、NumPy 2.3.2、SoundFile 0.14.0、ffprobe 8.0.1、DRP 4.3.0.19350、Apple Clang 和 Ninja。DRP 使用 48 kHz、5.1、PCM16，关闭 DAP、DRC、限幅及首端裁剪，显式模式另指定 `--ac4dec-out-cplx-level objects`。[实际播放参数](../../../tools/check_m2_short_timing.py) · [ICLForge 固定来源](https://github.com/iainchesworthlabs/iclforge/tree/5b4d9cd23663458b4d3b84d1666383eca310c957)

`forge_src` 指向该修订，`forge_build` 使用 ADR-0004 已有的 macOS arm64 标量构建目录。本次只重新编译了两份驱动的入口。没有历史构建时，可将 `forge_src` 指向相同修订的源码树，`forge_build` 指向已有构建区中用于此配置的目录，脚本会补编所需对象。临时音频与码流随各探针结束删除。

```sh
set -e
v="$PWD/docs/verification/m2-followup-52e031c"
mkdir -p artifacts
out=$(mktemp -d "$PWD/artifacts/m2-followup.XXXXXX")
build=$(cargo metadata --locked --no-deps --format-version 1 | python3 -c 'import json,sys; print(json.load(sys.stdin)["target_directory"])')
export MACINENCODE_SPEC_TABLES="$build/spec-tables"
python3 tools/gen_spec_tables.py --out "$MACINENCODE_SPEC_TABLES"
cargo build --locked --release --features spec-tables --example m2_encode
encoder="$build/release/examples/m2_encode"
forge_src="$PWD/artifacts/m2-acceptance-0b86ebf/forge/independent"
forge_build="$PWD/artifacts/m2-acceptance-0b86ebf/forge/forge-build"
python3 "$v/build_probes.py" "$forge_src" "$forge_build" "$out"
python3 "$v/short.py" "$encoder" "$out/short.json"
python3 "$v/seek.py" "$encoder" "$out/forge-probe" "$out/seek.json"
python3 "$v/count.py" "$out/object-probe" "$out/forge-probe" "$out/count.json"
python3 "$v/ramps.py" "$encoder" "$out/forge-probe" "$out/ramps.json"
python3 "$v/spatial.py" "$encoder" "$out/forge-probe" "$out/object-probe" "$out/spatial.json"
for report in short seek count ramps spatial; do
    cmp "$v/$report.json" "$out/$report.json"
done
```
