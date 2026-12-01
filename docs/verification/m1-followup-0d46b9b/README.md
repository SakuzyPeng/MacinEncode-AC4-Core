# M1 瞬态与互操作复核

2026-11-30 在 macOS arm64 复核 `0d46b9b`。11 个标准信号各取块自适应上限 136 和 160，重新生成的 22 条 AC41 及两台解码器的节目 PCM 哈希均复现 11 月 26 日的记录。逐条改用局部细化后，AC41 和当前 MP4 均与各自的块自适应输出逐字节相同。DRP 检查了呈现长度和五个非中置声道，Librempeg 在舍入前核对原生数字静音。[标准信号哈希](standard.json) · [正式验收方法](../../decisions/0003-minimal-encoding-subset.md#m1-音频验收方法)

## 采样 2047 起音

把种子 20261130 的原始 float32 PCM 送入固定版本 Librempeg 的 `qmf_analysis`，保留其分析、合成和浮点实现。送入的数据按 IMDCT 输出的幅度乘 32768，前补 2048 个零，按实际码流帧数排空，输出从采样 2625 起比较。关闭替换时，探针在 11 组脉冲上逐采样复现原版解码器的浮点输出。另从规范附件读取 QMF 窗，用 NumPy 按伪代码 65、66 独立计算，11 组未量化全带输出与探针的最大逐采样差小于 0.041 PCM16 LSB。[探针补丁](qmf-input.patch) · [原版解码路径](https://github.com/librempeg/librempeg/blob/4b7d0bf3002244073c8f7cbd0de6ecea464c83f2/libavcodec/ac4dec.c#L5520-L5588) · [ETSI Part 1 第 5.7 节](https://www.etsi.org/deliver/etsi_ts/103100_103199/10319001/01.04.01_60/ts_10319001v010401p.pdf)

第 0 帧内只有最后一个输入采样非零。周期 Hann 窗在该采样的权重为 `sin²(π/2048) ≈ 0.00000235`。滤波后的起音前响应即使峰值不足一个 PCM16 LSB，也会在舍入后留下非零采样，显著改变相对于这一帧微弱参考能量的 dB 比值。下表的频带误差均相对同一原始输入，使用现行比较器。

| Librempeg 路径 | 起音前浮点峰值（PCM16 LSB） | 起音前舍入后非零采样数 | 第 0 帧频带误差范围（dB） |
| --- | ---: | ---: | ---: |
| 原 PCM 只作 16 位舍入 | 0 | 0 | 0.00 至 0.00 |
| 原 PCM 通过解码器 64 子带 QMF，再作舍入 | 0.829 | 17 | +40.47 至 +54.19 |
| 块自适应实解 | 24.647 | 1616 | +82.89 至 +97.61 |
| 局部细化实解 | 0.918 | 32 | +44.98 至 +55.91 |

ADR-0003 的 PCM16 直通给此帧的上限为 +6 dB。若以原生 64 子带直通代入相同的向外取整公式，上限为 +55 dB，细化输出仍高 0.91 dB。将同一脉冲整体移到采样 4095，两档上限均在第 1 帧复现 +55.91 dB。移到采样 2048 时，第 0 帧的参考输入全零，依规则不参与频带判定；细化输出在该起音前仍测到 27.58 LSB 的峰值。[逐流测量及两种 Librempeg 对照](transients.json)

在实现中，`Variant::new` 对量化谱的重建 PCM 应用两路 QMF。`Model::reference` 则按现行 ADR，用原始 PCM 舍入结果确定全带门限，用经过 48 子带滤波的 PCM 确定 DRP 门限。因此公开细化编码器在这个跳步搜索时采用的全带上限是 +6 dB。[候选波形生成](../../../crates/macinencode-ac4-core/src/refinement.rs#L37-L47) · [对照与门限计算](../../../crates/macinencode-ac4-core/src/refinement/model.rs#L153-L168)

对采样 2047 的完整细化码流（上限 136），从同一 PCM 的固定因子编码提取变换块替换原帧，核对 AC41 CRC 和完整节目。块号从 0 起算。两端在第 0 帧各用自己的 QMF 直通定界，Librempeg 上限为 +55 dB，DRP 为 +54 dB。

| 第 1 块的比例因子（第 0、2 块保持 100、125） | AC41 字节 | Librempeg 第 0 帧最高误差（dB） | DRP 第 0 帧最高误差（dB） |
| ---: | ---: | ---: | ---: |
| 103 | 148527 | +57.66 | +52.71 |
| 104 | 148431 | +52.32 | +54.36 |
| 105（公开细化编码器） | 148330 | +55.91 | +52.32 |

第 1 块降到 102 时，第 123 条谱线的量化幅值超过 8191。对 103–105 分别另试五种更细的第 0 块因子、六种更细的第 2 块因子，两端第 0 帧的最高误差在 0.01 dB 精度下均与表中对应值相同。含原流在内的 44 个可编码组合都在至少一端超限，组合范围和各自的整段 SNR 见记录。[受控码流结果](block.json)

## 扩展瞬态的码率与频带

本组共 11 个脉冲输入，与正式验收共用其中的标准噪声脉冲。每组 196608 个采样，两种量化方式各取 136、160，共 44 条码流。六个既有输入在两个上限下的 12 条细化 AC41 哈希、两端按原口径超限的帧号均复现历史记录。新增输入包括同一种子的相邻采样和整帧平移、另一种子的帧末起音，以及将衰减时间常数从 480 缩至 120 个采样的脉冲。有效码率包括同步头、CRC 和排空帧。DRP 按其 48 子带对照判定，Librempeg 同时记录现行直通和 64 子带诊断对照。[输入生成和判定脚本](transients.py)

| 每个上限的 11 个脉冲输入 | Librempeg 现行对照通过 | Librempeg 64 带对照通过 | DRP 通过 | 按两端 QMF 对照同时通过 |
| --- | ---: | ---: | ---: | ---: |
| 块自适应 | 2 | 2 | 1 | 1 |
| 局部细化 | 6 | 6 | 9 | 6 |

第二组历史脉冲在细化后两端均通过，码率由 286.01 增至 287.01 kb/s。采样 2046 起音时，细化后的 Librempeg 和 DRP 最高误差分别为 +43.16、+43.30 dB，对照上限分别为 +41、+42 dB。新种子 3701 在采样 2047 起音时两端也均超限。快衰减输入的码率由 178.42 增至 204.54 kb/s（+14.64%），Librempeg 整体 SNR 由 42.57 提至 44.41 dB，第 94 帧仍测得 +6.06 dB，上限为 +6 dB。[按输入、帧号和模式记录的结果](transients.json)

DRP 的带宽另用 ADR-0003 已登记的 12 个单谱线探针复查。同一 AC41（SHA-256 `d62a8d41a6ab2c0afa88942c7c6f6a926493c29ef0751185f09e830d2e4651c9`）常规解码输出的 200704 个中置 PCM16 与历史记录逐样本相同，小端 PCM 的 SHA-256 为 `23b3ffcdd3dff2330cab0fbc5a45089aa83047b24ad84981c792d909e71727ac`。现有观测支持输出等效于保留 48 个子带，仍缺播放器内部限带环节的直接数据。[原探针与 18 kHz 对照](../../decisions/0003-minimal-encoding-subset.md#18-khz-截止的码流与-qmf-对照)

## 子流顺序、dialnorm 和版本信令

输入为标准 997 Hz、−20 dBFS 正弦，上限 136，共 50 帧。交换音频和 presentation 子流时，同步改写两个索引、长度表和载荷顺序，重算 CRC。两种封装逐帧提取的载荷相同，MediaInfo 读回正确索引、元数据和 0–49 帧号。在两种顺序下，DRP 同一设置的节目 PCM16 逐样本相同，Librempeg 的全部未裁剪 float32 PCM 也各自逐样本相同。对单独修改 presentation 的 `dialnorm_bits` 作如下对照。DRP 关闭 DAP、DRC 和限幅，音量为 1，取中置。[四条码流与节目 PCM 哈希](interop.json)

| dialnorm | DRP 输出参考电平 | 相对原始设置的稳态增益（dB） |
| ---: | ---: | ---: |
| −31（124） | −31 | 0.0000 |
| −31（124） | −23 | +8.0000 |
| −23（92） | −31 | −7.9955 |
| −23（92） | −23 | +0.0045 |

增益取输入时间 `[8192, 81920)` 的能量比。DRP 同步帧自 3392 起的节目等于 MP4 编辑输出。Librempeg 在两种 dialnorm 下的 float32 输出完全相同，其固定版本对 presentation 子流按声明长度跳过。MP4 测试显式忽略 Librempeg 的编辑列表，以比较全部原始帧。[解码器的子流处理](https://github.com/librempeg/librempeg/blob/4b7d0bf3002244073c8f7cbd0de6ecea464c83f2/libavcodec/ac4dec.c#L6876-L6897)

MediaInfo 从 TOC 与 DSI 读回的码流版本、presentation 版本和 md_compat 依次为 2、1、0，Bento4 读出 `ac-4.02.01.00`。Part 2 Annex C 将同步帧信令交由 Part 1 Annex G 定义，C 的示例说明与自身首段 `02` 冲突。结合 G.2 所引 F.1.1 的字段次序和 Part 2 E.13，M1 同步帧的传输信令取 `audio/ac4; version=02.01.00`。此处的外部读回覆盖媒体中的字段和 MP4 codec string，HTTP 参数的接收端协商另属传输层。[ETSI Part 1 G.2](https://www.etsi.org/deliver/etsi_ts/103100_103199/10319001/01.04.01_60/ts_10319001v010401p.pdf#page=315) · [ETSI Part 2 Annex C](https://www.etsi.org/deliver/etsi_ts/103100_103199/10319002/01.03.01_60/ts_10319002v010301p.pdf#page=219) · [ETSI Part 2 E.13](https://www.etsi.org/deliver/etsi_ts/103100_103199/10319002/01.03.01_60/ts_10319002v010301p.pdf#page=240)

## 静音 MP4 多出的一个采样

以相同的 12 个静音帧测试 33 个编辑区间。只改 `mvhd`、`tkhd` 的呈现时长和 `elst` 的窗口，Bento4 逐项核对写入值。DRP 在 `D=1000, N=2049` 时把编辑起点换算为 20,833,333 ns。换回 48 kHz 为 999.999984 个采样，首个解码缓冲的日志记录裁去 999、保留 1049，第二个保留 1001，WAV 合计 2050。多出的是起点前一个采样。网格内也观察到仅在末端多保留一个采样的组合，如 `D=999, N=2049`。[每个区间的时间戳与逐块裁剪](edits.json)

编码器取 `D=3392` 时，编辑起点 70,666,666 ns 相对第二个缓冲的起点 42,666,666 ns 恰好相差 1344 个采样。`N=2049` 实际输出 704 + 1345 个采样。这次覆盖的 15 个 `N` 从 1 到 4097，长度全部精确。[记录脚本](edits.py)

## 复跑

使用 Rust 1.98.0、NumPy 2.3.2、SoundFile 0.14.0、DRP 4.3.0.19350、MediaInfoLib 26.01、Bento4 1.6.0.0 和 ffprobe 8.0.1。原版 Librempeg 的修订为 `4b7d0bf3002244073c8f7cbd0de6ecea464c83f2`，本次二进制 SHA-256 为 `6b6debdb0ac3fab4715778e49a5b10d757092adb65927a31326ea74955bacd9a`。

从仓库根目录运行，`LIBREMPEG` 指向该修订的原版可执行文件。先准备例程和临时输出目录。

```sh
v="$PWD/docs/verification/m1-followup-0d46b9b"
mkdir -p artifacts
out=$(mktemp -d "$PWD/artifacts/m1-followup.XXXXXX")
build=$(cargo metadata --locked --no-deps --format-version 1 | python3 -c 'import json,sys; print(json.load(sys.stdin)["target_directory"])')
export MACINENCODE_SPEC_TABLES="$build/spec-tables"
python3 tools/gen_spec_tables.py --out "$MACINENCODE_SPEC_TABLES"
cargo build --locked --release --features spec-tables --example m1_encode --example m1_signals --example m1_compare --example m1_silent
examples="$build/release/examples"
mkdir "$out/signals"
"$examples/m1_signals" "$out/signals"
```

在该 Librempeg 修订的临时源码目录中构建 QMF 探针。补丁只在设置 `M1_QMF_PCM` 时替换单声道、2048 采样的 IMDCT 输出，按未回绕的帧号取数据。本次补丁前后 `libavcodec/ac4dec.c` 的 SHA-256 依次为 `b3a7b6e81a0d6131b343d6c7decf04bf2e2b47e183a6600f23e919d395dc9f84`、`9c84a1151530d70417ae65e512794fe29c735eb6857860e52640bd5170069937`。

```sh
(
  cd "$LIBREMPEG_SRC" || exit 1
  set -e
  patch -p1 -i "$v/qmf-input.patch"
  ./configure --disable-everything --disable-network --disable-doc --disable-autodetect --disable-debug \
    --disable-ffprobe --disable-ffplay --enable-agpl --enable-decoder=ac4 --enable-demuxer=ac4,mov \
    --enable-parser=ac4 --enable-encoder=pcm_f32le --enable-muxer=pcm_f32le,wav \
    --enable-protocol=file,pipe --enable-filter=aformat,asf2sf,anull,atrim --enable-ffmpeg
  make -j4 ffmpeg
  cp ffmpeg "$out/librempeg-qmf"
)
export OPENBLAS_NUM_THREADS=1 VECLIB_MAXIMUM_THREADS=1
python3 "$v/standard.py" "$examples" "$LIBREMPEG" "$out/standard.json"
python3 "$v/interop.py" "$examples" "$LIBREMPEG" "$out/signals" "$out/interop.json"
python3 "$v/edits.py" "$examples" "$out/edits.json"
python3 "$v/transients.py" "$examples" "$LIBREMPEG" "$out/librempeg-qmf" "$out/signals" "$out/transients.json"
python3 "$v/block.py" "$examples" "$LIBREMPEG" "$out/librempeg-qmf" "$out/block.json"
for name in standard interop edits transients block; do diff -q "$v/$name.json" "$out/$name.json" || exit 1; done
```
