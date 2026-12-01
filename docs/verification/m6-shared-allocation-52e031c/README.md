# M6 共享声道的余量细化与 128 kbps 频带损失

以 `52e031c` 的公开编码器为基线，在 macOS arm64 上复查 ADR-0011。五路独占锚点、十五路错位粉噪及同带共享环绕双对象均沿用已登记输入。比例因子上限为 160，无 LFE。统一偏移与余量细化的 16 对完整码流逐帧使用相同预算，共 1136 对帧。基线的 16 对 AC41、MP4 哈希及每条流读回的 dry 索引哈希均复现 M7-1 的 23 带记录。[输入清单](../m7-1-b07e7f2/input-hashes.json) · [基线码流与 dry 哈希](../m7-1-b07e7f2/structure.json)

## 128 kbps 的 3981 Hz 频带

五路粉噪各占一个锚点。SIMPLE 左环绕的节目采样 `[6144, 8192)` 对应 MDCT 块 3 与 4 的重叠。按原验收的 2048 点周期 Hann 窗计算，3981 Hz 带占该帧各 1/3 倍频程参考能量之和的 −14.20 dB，入选门限为 −30 dB。这个频带涵盖以 0 为起点的 MDCT 谱线 303–380，共 78 条。下表的能量偏差与带内 SNR 都在同一节目窗口计算。[逐项测量与两种封装哈希](band.json)

| 码率与写法 | Ls 比例因子，块 3 / 4 | 带内非零谱线，块 3 / 4 | DRP 核心能量偏差 | ICLForge 对象 3 能量偏差 | DRP 带内 SNR |
| --- | ---: | ---: | ---: | ---: | ---: |
| 128 kbps，统一偏移，23 带 | 180 / 182 | 0 / 0 | −82.47 dB | −89.78 dB | 0.00 dB |
| 128 kbps，自动 7 带 | 180 / 182 | 0 / 0 | −82.47 dB | −89.78 dB | 0.00 dB |
| 128 kbps，每路最多细化一步，23 带 | 180 / 181 | 0 / 0 | −80.87 dB | −89.88 dB | 0.00 dB |
| 128 kbps，仅两块 Ls 取自 256 kbps，23 带 | 176 / 179 | 13 / 2 | −0.36 dB | −0.35 dB | 0.67 dB |
| 256 kbps，统一偏移，23 带 | 176 / 179 | 13 / 2 | −0.36 dB | −0.35 dB | 0.67 dB |
| 768 kbps，统一偏移，23 带 | 165 / 167 | 67 / 56 | +0.03 dB | +0.04 dB | 13.95 dB |

按输入 PCM 独立加 KBD 窗、直接求余弦和，再用实传比例因子计算最近的量化级。两块内的 156 个整数逐项等于 ICLForge 从码流读出的值。缺省 128 kbps 下，两块最强的带内谱线分别只有零与首个非零重建级分界幅度的 92.55% 和 62.83%。自动 7 带复现了已登记的显式 7 带码流，这两块的 Ls 比例因子仍为 180、182。[独立变换与计量](band.py) · [ICLForge 谱读取器](spectrum.cpp)

把同一输入的 256 kbps 码流中这两个块的 Ls `sf_info` 和 `sf_data` 移入原 128 kbps 流，保留其他四路核心、dry、两份 OAMD 和 presentation。块 3、4 原先各有 91 字节填充，替换分别用去 80、25 字节，仍余 11、66 字节。全轨 98 帧中只改这两帧，raw 长度仍为 682、683 字节。核对了 AC41 CRC、MP4 样本及 DSI，DRP 两种封装的核心节目 PCM 相同，其他五个输出声道与基线逐值相同，ICLForge 的其他四个对象也逐值相同。对该窗口已有足够的帧内余量恢复频带能量。恢复后的带内波形 SNR 为 0.67 dB。该对照按已知缺口选择声道和帧。[受控码流的填充、频带 SNR 与 PCM 哈希](band.json)

## 共享声道的 dry 与显式对象渲染

沿用 ADR-0011 的细化探针，先求正式编码器的最小统一偏移，再按细化一步可减少的谱域平方误差占该路能量的比例排序。每路最多减一级，每次按新核心重算 dry，实写整帧后检查预算。表中是十五路粉噪从统一偏移切换到细化的全节目 SNR 增量。DRP 两列分别将五个全带声道的信号、误差能量合计，以未量化五路下混作参照。ICLForge 逐对象与其原始 PCM 比较，再求十五个 SNR 的算术平均与最低值。[原探针](../m6-cbr-followup-44a1569/allocation.patch) · [逐档、逐对象结果](shared.json)

| 核心 | kbps | DRP 核心混音 | DRP 显式对象混音 | ICLForge 对象平均 | ICLForge 对象最低值 |
| --- | ---: | ---: | ---: | ---: | ---: |
| SIMPLE | 128 | +0.186 dB | +0.183 dB | +0.0420 dB | +0.0294 dB |
| SIMPLE | 256 | +0.276 dB | +0.280 dB | +0.0496 dB | +0.0171 dB |
| SIMPLE | 768 | +0.188 dB | +0.129 dB | +0.0086 dB | +0.0003 dB |
| A-SPX | 128 | +0.193 dB | +0.177 dB | +0.0422 dB | +0.0067 dB |
| A-SPX | 256 | +0.274 dB | +0.273 dB | +0.0504 dB | +0.0221 dB |
| A-SPX | 768 | +0.166 dB | +0.127 dB | +0.0066 dB | +0.0015 dB |

在 128、256 kbps 的四组十五路粉噪里，每个对象均有改善。768 kbps 的 SIMPLE 有三个对象回落，A-SPX 有两个，最大回落为 SIMPLE 对象 12 的 0.00202 dB。共享环绕双对象另测相同六种组合。两对象同为 7312.5 Hz，弱对象比强对象低约 46 dB。只有 SIMPLE 256、A-SPX 128 和 A-SPX 256 各细化了停音附近的编码帧 24。六组在节目采样 `[16384, 32768)` 的 DRP 核心、显式对象混音及 ICLForge 两个对象分别与基线逐采样相同。该窗口的 ICLForge 弱对象 SNR 约 0.31 dB。[逐场景 PCM 差异与窗口读数](shared.json)

在细化后的核心上另装回同帧统一偏移的 dry，独立读回矩阵的每个索引，两份 OAMD 与 presentation 逐位核对。16 组的 DRP 核心 PCM 均与重算 dry 时逐采样相同。十五路粉噪在 512 帧中改动 37458 个索引。仅重算 dry 带来的对象平均 SNR 增量为 0.00013–0.01034 dB，单个对象也有回落。五路独占锚点时，各档位的 dry 全部相同，装回原 dry 的三路解码输出均与细化流相同。[语法读回、填充对照与实解](shared.py)

装回旧 dry 的诊断流有 38 帧超过原预算 1–7 字节。出现超额的组合把两条同核心对照流都补到每帧 8000 字节，并逐样本核对单改填充的输出与原始细化流相同。其余组合直接沿用原帧预算。统一偏移与重算 dry 的细化探针始终按原预算比较。DRP 用静音末帧的三个副本预卷，保持分数帧长的三帧周期，节目自采样 9536 起。ICLForge 从原始帧解码，节目自采样 3361 起。[逐组超额帧与最大字节数](shared.json)

## 其余遗留项

ADR-0011 第 7 条的参数侧优化已推进到 M7-1，已有显式带数、自动选带、稀疏矩阵与对象缺席的验收。跨帧时间差分与 OAMD 复用属于 M7-2。参数粗量化和每帧多个数据点、核心逐带比例因子与噪声整形、ABR 跨帧借位、更低的 A-SPX 交叉频率及 7 点、9 点核心仍是后续工作。五锚点起音的波形误差已有独立测量，可闻程度仍待听测。[参数侧的阶段与验收](../../decisions/0012-ajoc-parameter-side-rate.md) · [M6 的决策与起止窗口](../../decisions/0011-dynamic-core-constant-bit-rate.md)

## 复跑

从仓库根目录执行。实验使用 Rust 1.98.0、Python 3.13.2、NumPy 2.3.2、SoundFile 0.14.0、ffprobe 8.0.1、DRP 4.3.0.19350 和 ICLForge `5b4d9cd`。`INPUTS` 取 M7-1 的 `cases.py prepare` 产物。`SEEK` 为 M6 的独立语法读取器，`FORGE_BUILD` 为含 `build.ninja`、ICLForge 链接对象及 `forge-probe` 的原构建目录。频带探针只另外编译一个读取器。[输入准备](../m7-1-b07e7f2/README.md) · [独立解码驱动与构建版本](../m6-acceptance-863bd0f/README.md)

```sh
DIR=docs/verification/m6-shared-allocation-52e031c
BUILD=$(cargo metadata --locked --no-deps --format-version 1 | python3 -c 'import json,sys; print(json.load(sys.stdin)["target_directory"])')
export MACINENCODE_SPEC_TABLES="$BUILD/spec-tables"
python3 tools/gen_spec_tables.py --tables all --out "$MACINENCODE_SPEC_TABLES"
cargo build --locked --release --all-features --example m3_encode
mkdir -p artifacts
WORK=$(mktemp -d "$PWD/artifacts/m6-shared.XXXXXXXX")
python3 "$DIR/encode.py" "$INPUTS" "$BUILD/release/examples/m3_encode" "$WORK"
python3 "$DIR/shared.py" "$INPUTS" "$WORK" "$SEEK" "$FORGE_BUILD/forge-probe"
python3 "$DIR/band.py" "$INPUTS" "$WORK" "$SEEK" "$FORGE_BUILD" "$BUILD/release/examples/m3_encode"
cmp "$DIR/shared.json" "$WORK/shared.json"
cmp "$DIR/band.json" "$WORK/band.json"
```
