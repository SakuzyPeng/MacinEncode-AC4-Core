# ADR-0011 码率读数、起音与声道分配复跑

输入和读取工具样流取自第 6 条验收目录的 `scenes/`、`noise/` 和 `mac/noise5-simple-*/`。其中五锚点 PCM、粉噪循环移位及四条 MP4、AC41 均核对已有记录。音频测试用本地生成的全部码表、NumPy、SoundFile、ffprobe、DRP 和 ICLForge 的 `seek.cpp` 驱动。本次在 macOS arm64 上使用 DRP 4.3.0.19350、ICLForge `5b4d9cd`。[输入准备与独立驱动](../m6-acceptance-863bd0f/README.md) · [工具和码表哈希](../m6-acceptance-863bd0f/summary.json)

从仓库根目录运行，`M6_WORK` 指向上述验收目录，`SEEK_DRIVER` 指向已链接的驱动，`audio` 为将要创建的目录。

```sh
DIR=docs/verification/m6-cbr-followup-44a1569
OUT="$PWD/artifacts/m6-cbr-followup"
mkdir -p "$OUT"
python3 "$DIR/readers.py" "$M6_WORK" "$OUT/readers.json"
python3 "$DIR/measure.py" "$M6_WORK" "$SEEK_DRIVER" "$OUT/audio"
```

- `readers.json` 保留两种封装的逐工具读数，空值表示所选报告未给出该字段。MediaInfo 取音轨的完整 JSON 和 `--Details=1` 跟踪。GPAC 取 `gpac -i FILE inspect:full`、`MP4Box -info 1 FILE` 与 `MP4Box -std -diso FILE`。ffprobe 分别取音轨和整个文件的 `bit_rate`。256 kbps 的 DSI 对照另行核对 98 个媒体样本。[MediaInfo 字段表](https://mediaarea.net/en/MediaInfo/Support/Fields) · [MP4Box 输出选项](https://wiki.gpac.io/MP4Box/mp4box-dump-opts/)
- `measure.py` 从 `44a1569` 导出源码，两次直接编译同一份 `m3_encode.rs`。基线使用正式编码器，第二次在临时源码中应用 `allocation.patch`。两者复用 Cargo 的 release `libm` 和已生成的码表。基线的两条 768 kbps 五锚点流复现原验收的两种封装哈希。本次另用 Cargo release 的正式例程重编，34 组基线的 AC41 和 MP4 分别逐字节相同。
- 每条流均核对 AC41 CRC、MP4 样本、两路子流和填充。各 CBR 帧核对预算、TOC 和 DSI。ICLForge 从码流读取各路的参考比例因子。DRP 核心模式输出 5.1 PCM16，两种封装的节目窗口逐值比较。结果数组的声道顺序均为 L、R、C、Ls、Rs。
- `onsets.json` 包含 24 次编码。16 次使用正式的固定量化或统一偏移，8 次在 128、256 kbps 下试验用填充余量细化。SNR 按窗口内参考能量与误差能量之比计算，单位 dB。起音后的 256 或 2048 点从正弦开始处算起，稳态取相对起音的 `[8192, 40960)`，停音窗口以相对起音的第 48000 点为右开边界。带静音的对照另测紧邻正弦两端、各 2048 点的峰值，单位为 PCM16 幅值。
- `allocation.json` 包含 72 次等预算编码，涵盖统一偏移、强路优先、弱路优先和用填充余量细化。源为五路错位粉噪的前 32768 个采样，各占一个锚点。等电平组保留原幅度，另外两组的幅度依次除以 `[1, 2, 4, 16, 64]` 及其逆序。全带总 SNR 先对时间和五路声道合计能量，再求比值。18 kHz 以下 SNR 另在 2048 点矩形窗上按单边频谱能量计算。`nonuniform_frames` 和 `max_distinct_offsets` 分别统计实际使用多种偏移的帧数和单帧最多用到的偏移数，由各路实传比例因子与同帧基线之差求得。
