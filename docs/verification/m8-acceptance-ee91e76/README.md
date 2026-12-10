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
