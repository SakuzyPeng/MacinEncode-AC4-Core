# M8 验收记录

验收基线为 `ee91e761ce4c52f272f69dd64293fcc6125b8f8c`。本目录按 ADR-0013 至 ADR-0019 区分结构、实际解码和质量约束。未完成的条款不计作通过。

## 编码与跨平台

[292 组正式配置的输出和拒绝记录](cross.json)。同一个 Rust 1.98.0 release 例程分别构建为 macOS arm64 和 Linux x86_64，后者在 Debian 12 amd64 容器中实际执行。对照逐文件读完整字节。267 组 AC41 和 MP4 全部相同，另有 25 组在相同帧报告相同的子流上限或码率预算错误，未生成输出。拒绝组不能用于音频等价或音质验收。

[场景与编码矩阵](streams.py)。`M7_INPUTS` 是 M7-1 验收输入；新增场景均由脚本生成。`LINUX_ENCODER` 可以是把命令转发给另一平台的可执行程序，两端须看到相同的输入与输出路径。自本仓库根目录运行，命令中的工作目录应为新的本地实验目录。

```sh
V=docs/verification/m8-acceptance-ee91e76
mkdir -p artifacts
WORK="$(mktemp -d "$PWD/artifacts/m8-acceptance.XXXXXX")"
python3 "$V/streams.py" prepare "$WORK" "$M7_INPUTS"
python3 "$V/streams.py" mac "$WORK" "$MAC_ENCODER"
python3 "$V/streams.py" linux "$WORK" "$LINUX_ENCODER"
```

## 参数写入、增益与时序

[39 个原型向量在两种核心下的结果](controls.json)。粗量化 7 个、两个数据点 9 个、wet 14 个、逐对象约简 9 个。先独立写出一段参数，再替换有声 SIMPLE 和 A-SPX 的对应字段。无跨帧前值的用例在真正的第 6 帧入口测试，有前值的用例在第 2 帧依赖帧测试。[读回器](readback.py) 按码表还原每个数据点，不调用 Rust 编解码逻辑。粗量化行与同级细量化对照相差恰好一倍的索引，约简行按表 28 展开后与原行相同。78 条测试流的两种封装在 DRP 核心和对象模式下均与各自的绝对对照逐样本相同；ICLForge 对象和混音 PCM 也相同。各入口另独立冷启。I 帧第二点允许时间差分的实验写法单独登记，正式例程保持原写法。

[中置对象的 65 个整数增益](gains.json)。测试读取稳态 4500 Hz 参数带，核对表 29 的五列索引。保留原增益的核心及 dry，把上混 OAMD 改为中置、0 dB，DRP 稳态幅度与同一输入的 M2 相比。全部 65 档实测值与预测的差都在 ±0.10 dB 内，最大绝对差 0.0545 dB。这里检查预测准确度；粗量化自身只有 10 档能把相对本体的电平误差控制在 ±0.10 dB 内。文件另列原始 OAMD 呈现的 PCM16 读数，弱信号会受输出精度影响。

[开关脉冲](timing.json) 的第 12 帧在时隙 7、16、31 从零切换为单位附近的系数，下一帧从时隙 0 回到零。分别在上升沿和回落沿附近放入脉冲，按相同核心的恒定系数对照归一化。相对六时隙模型，DRP 与两个边沿都在起始时隙推进的最大绝对差为 0.000048，ICLForge 与两个边沿都在下一时隙推进的最大绝对差为 0.000007。

[白噪去相关试验](decorrelation.json) 固定一个中置对象并逐路启用非零 wet 系数。消除对 dry 的投影后，两台解码器的三个输出依次与独立的 D0、D2、D1 模型最相关，相关系数均大于 0.997。未投影的 wet 分量与 dry 的相关系数绝对值小于 0.011。残差与 dry 的功率比为 0.234–0.240，忽略瞬态衰减的模型为 0.241。滤波器系数由本地 Part 1 表 199–201 独立读取，不入库。

复跑需要 DRP、ffprobe、NumPy、SciPy、SoundFile、pypdf、本地规范和 [M7-2 的三个独立驱动及 pack 源码](../m7-2-acceptance-26df4ba/README.md)。`SEEK` 来自 M6，`COLD` 使用支持 settled-resends 的版本。将两端的入口分别放在 `$WORK/m3-mac` 与 `$WORK/linux-encoder` 供受控流脚本调用，后者仍须在 Linux 上实际执行。以下各步从仓库根目录运行。

```sh
cargo build --locked --release --all-features --example m2_encode --lib
rustc --edition 2024 -O docs/verification/m7-2-acceptance-26df4ba/pack.rs \
    --extern macinencode_ac4_core="$TARGET/release/libmacinencode_ac4_core.rlib" \
    -L dependency="$TARGET/release/deps" -o "$WORK/pack"
python3 "$V/controls.py" "$WORK" "$SEEK" "$FORGE_PROBE" "$COLD" "$WORK/pack"
python3 "$V/gains.py" "$WORK" "$MAC_ENCODER" "$TARGET/release/examples/m2_encode" "$SEEK"
python3 "$V/signals.py" timing "$WORK" "$MAC_ENCODER" "$SEEK" "$FORGE_PROBE"
python3 "$V/signals.py" decorr "$WORK" "$MAC_ENCODER" "$SEEK" "$FORGE_PROBE"
```

## 正式流、入口和音质

另补 25 个可编码配置。两批共 317 组，其中 292 组写出 16,478 帧，两种封装在两平台逐字节相同。[逐项状态和固定量化对照](summary.json) · [完整质量数据，gzip 压缩 JSON](production.json.gz) · [展开到 64 个 QMF 子带的系数哈希、核心位数及填充](indices.json)。

- 每帧核对 AC41 CRC、MP4 样本字节和同步表、子流长度、CBR 计划帧长、核心边界、两份 OAMD 与所有数据点。独立 Huffman 计位与例程摘要一致。5,604 个实际入口的冷启读值与连续读回一致。
- 185 条开启 N = 24、时间差分和 OAMD 复用的成功码流共有 820 个入口。每次都从入口直至下一入口或片尾，核对冷启核心和逐对象 PCM。对照保留已选定的核心谱，把 dry、wet 改为频率差分，并显式写出每个对象的 OAMD。两条无 wet 的补充截片在某帧同时写全体绝对参数需要 8,280 字节，超过 8,192 字节子流上限。这两条用两份合法对照按奇偶对象分别比较，覆盖全部对象，均逐样本相等。全带核心另作整体比较。
- 固定量化下，粗细量化的 8 组、单点与两点的 27 组对照，核心与两份 OAMD 的位串、DRP 核心 PCM 均相同。五锚点的 4 组全零 wet 对照，以及开关带数约简的 27 组，还核对了 DRP 对象模式和 ICLForge 对象与混音的完整 PCM，全部相同。27 组都实际发生约简，共 2,770 个对象帧以较少带数写出，展开的 dry 索引逐子带不变。
- 质量由节目输入独立计算。ICLForge 按 3,361 采样延迟裁对象本体，DRP 按 3,392 采样延迟裁 5.1 混音。对象登记全带 SNR 和 31 个 1/3 倍频程的能量误差。跳变另按含跳变的节目帧计算局部 SNR。平滑另按对象、声道、参数带记录相邻数据点索引差的 RMS。余量细化的混音 SNR 按五路全带声道合计，LFE 不计入分子和分母。DRP 输出全静音的播放模式不报作音质数据。

### 代表性结果

以下 SNR 单位为 dB。对象平均值是同一场景各对象 SNR 的算术平均，混音列使用 DRP 显式对象模式。

| 场景和比较条件 | 对照 | 启用后 | 指标 |
| --- | ---: | ---: | --- |
| 共享环绕双对象，SIMPLE 256 kbps，23 带，细量化改粗量化 | 19.619 | 9.023 | 对象平均 SNR |
| jump15，SIMPLE 768 kbps，23 带，一个改两个数据点 | 2.076 | 3.342 | 对象平均 SNR |
| noise15，SIMPLE 256 kbps，23 带，平滑 0 改 15，N = 24 | 2.360 | 1.432 | 对象平均 SNR |
| noise5 加 LFE，SIMPLE 256 kbps，7 带，统一偏移改余量细化，N = 24 | 7.356 | 7.715 | 混音 SNR |
| noise20，SIMPLE 256 kbps，7 带，等级 4，同上 | 7.239 | 7.564 | 混音 SNR |

共用中置的两个粉噪对象在固定量化时，只写 dry 的输出相关系数为 0.775，各自能量比输入低约 2.5 dB。启用一路去相关器后相关系数为 0.013，两路能量偏差分别为 +0.290、−0.492 dB。noise15 在 256 kbps 下改写三路 wet，则对象平均 SNR 从 2.306 降到 0.663 dB。去相关恢复能量与原始波形的 SNR 衡量的是不同效果。

上述 noise15 的平滑试验中，各行各带的索引差合计 RMS 从 0.961 降到 0.462，时间差分行占比从 45.7% 升到 64.4%。音质收益随输入和设置而异，本次没有新增自动档位。

### 预算边界

25 个拒绝均来自原配置，两端的失败帧和错误文本相同。完整 noise15 的 23 带固定量化、完整 noise5 的 SIMPLE 固定量化等会超过子流上限。jump15 的 SIMPLE 256 kbps、23 带双点在第 96 帧至少需要 1,443 字节，预算为 1,365 字节。这些配置没有可供解码的完整节目。

补测保留原始音频。完整 noise15 的固定量化用 A-SPX、3 带完成单点/双点约简及平滑对照，SIMPLE 另取原输入的 `[2048, 8192)`、7 带截片。完整 jump15 在固定 A-SPX、3 带和 SIMPLE 256 kbps、7 带下完成单点/双点对照。原配置的拒绝与补测正例分别登记。

## 17–20 对象与等级选择

[MediaInfo、GPAC 和 DRP 逐项读数](presentations.json) 也含 15、16 对象。36 条正式流逐一核对 MediaInfo 的 presentation 等级、对象配置，以及 GPAC 从 dac4 读出的核心与上混数、mdcompat 和 PID 的完整 codecs。Dolby 256 kbps 样本 SHA-256 与 ADR-0009 的登记相同，两个工具都读到 20 个全带对象、5 个全带核心及等级 4。MediaInfo 报告独立 LFE，GPAC 报告 `ac-4.02.01.04`。

在 23 带固定量化标记上，DRP 4.3.0.19350 对 15 对象等级 1、3 和 16、17 对象等级 3 的常规、显式核心、显式对象模式都有声。等级 4 在常规模式静音，两个显式模式有声。等级 7 的三个模式均静音。AC41 与 MP4 的选择结果一致。对显式对象模式有声的配置逐对象改为中置单听，135 次测量都识别到正确的频率。ICLForge 在相同对象数的 23 带样本中，各等级均识别出全部对象。

另测的 24 条 7 带 A-SPX 标记流仍有同一核心、同一参数带内的串扰。每条有 1–3 个对象的最强频率来自其他输入。不能将 23 带的身份结论推广到这组拥挤标记。

## 复跑正式矩阵

```sh
python3 "$V/streams.py" prepare "$WORK" "$M7_INPUTS" --supplement
python3 "$V/streams.py" mac "$WORK" "$MAC_ENCODER" --supplement
python3 "$V/streams.py" linux "$WORK" "$LINUX_ENCODER" --supplement
python3 "$V/production.py" "$WORK" "$SEEK" "$FORGE_PROBE" "$COLD"
python3 "$V/production.py" "$WORK" "$SEEK" "$FORGE_PROBE" "$COLD" --supplement
python3 "$V/indices.py" "$WORK" "$SEEK"
cc -Wall -Wextra -Werror "$V/gpac_fields.c" $(pkg-config --cflags --libs gpac) -o "$WORK/gpac-fields"
python3 "$V/presentations.py" "$WORK" "$WORK/gpac-fields" "$SEEK" "$DOLBY_256_MP4"
python3 "$V/report.py" "$WORK" "$WORK"
```

`DOLBY_256_MP4` 为本地已有的对照媒体，脚本核对哈希，不复制或分发该媒体。MediaInfo、GPAC 及其开发头文件均需在比较机可用。生产矩阵的原始输入和临时 PCM 均不提交。
