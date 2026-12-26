# M9 多路动态核心独立验收

## M9-1　读回和标定准备

基线是 `e11d6df`。[六条五路编码与十二份外部样本的读回记录](baseline.json)由 [baseline.py](baseline.py) 生成。脚本先核对 M8 的两个封装哈希以及 M4 登记的外部样本哈希。所有音频都来自已有本地测试资料。

- [probe.cpp](probe.cpp) 只链接 ICLForge `5b4d9cd23663458b4d3b84d1666383eca310c957`。按原始帧读出子流索引、元素标志和位偏移，连续解析和每个实际入口重启解析的全部字段必须相同。核心与完整解码各自输出逐对象 PCM 和元数据更新，拒绝掩错输出。
- [audit.py](audit.py) 按 `TS103190-2:v1.3.1:6.2.4.4` 核对自产流每个双声道元素、配置位、中置和扩展数据的边界，并把字段回指到原始比特。逐帧核对 CRC、MP4 样本、同步表、TOC、DSI 和两份 OAMD。M8 的参数读回和 DSI 检查新增可选的实际核心路数，省略时仍取五路。
- 外部样本另有 OAMD 子流，元素内部写法也不同。只按其声明的拓扑、[M4 记录](../m4-controls-6a9f915.json)和[独立坐标清单](../m4-core-grid-11a43f0.json)核对。四种路数共 1,140 帧、65 个入口、10,252 个全带核心对象更新全部吻合。该项验证读端，不计作 M9 新编码器的正例。
- M8 的 SIMPLE 和 A-SPX 分别覆盖逐帧入口、N = 24 复用和带 LFE，共 156 帧、110 个实际入口。五路标记在核心输出的 `[3361+12000, 3361+36000)` 窗口内全部正确，最大电平偏差 0.031 dB 以内。对每条解码后的核心 PCM 交换第 0、4 列，均准确检出这两列。此处只修改测量输入，未修改码流。
- [reference.py](reference.py) 按 `TS103448:v1.1.1:5.2.2` 和附录 A 的适用布局，在相邻层、排和列之间独立插值。核心 OAMD 坐标和声像目标分开处理。五路使用表 A.3，七、九、十一路分别使用表 A.8、A.7、A.5 的布局，按核心对象顺序定位。四分之一位置取向外相邻的可编码点作独占列探针。该选择是测量约定。
- [材料清单](materials.json)按原始噪声种子与对象数分隔标定、开发及正式验收数据。[生成器](materials.py)按对象顺序对 48 kHz 小端浮点本体和场景文本分别取 SHA-256。移位、截片、派生位置与不同码率均跟随原材料分组。既有 M8 场景只用于回归和开发对照。正式验收集在冻结候选、阈值和评分规则前只生成输入清单，不参与调参。

### 复跑

从仓库根目录运行，Python 3.13 环境使用 NumPy、SciPy、SoundFile、pypdf，命令行提供 ffprobe。验证脚本不能用 `python -O`。本机用 [M6 同版 forge-probe](../m6-acceptance-863bd0f/README.md) 的 Ninja 构建目录链接独立驱动，不需要重新构建 ICLForge。该目录中原探针的 SHA-256 是 `499186a80d0b589b9321ea25a320c99ad9f70d07d9aa83b0b5f0524cd5dbe4fd`。

`VECTORS` 指向按 M4 清单的场景名组织、媒体位于各 `encoded/` 子目录的本地测试向量目录。`M8_MAC` 是按 [M8 验收说明](../m8-acceptance-ee91e76/README.md) 生成的 mac 目录。`WORK` 使用已有或新建的本地实验目录。

```sh
V=docs/verification/m9
python3 "$V/build_probe.py" "$FORGE_BUILD" "$WORK/probe"
python3 "$V/test_reference.py"
python3 "$V/materials.py" "$WORK/materials.json"
cmp "$WORK/materials.json" "$V/materials.json"
python3 "$V/baseline.py" "$WORK/probe" "$VECTORS" "$M8_MAC" "$WORK/baseline.json"
cmp "$WORK/baseline.json" "$V/baseline.json"
```
