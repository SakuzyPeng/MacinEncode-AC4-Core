# 验收方法与记录

编码器能写出码流，不等于码流正确。本文说明怎样判定一个子集通过验收，以及各项记录在哪里。

## 验收层次

| 层次 | 检查内容 | 依据 |
| --- | --- | --- |
| 结构 | 语法字段、子流边界、CRC、MP4 box 和 `dac4` | 独立读取工具、测试外的位级原型 |
| 时间 | 延迟、编辑窗口、事件时刻和随机访问入口 | 已知采样坐标上的脉冲、切换点和冷启动对照 |
| 音频 | SNR、频带能量、电平、对象身份和泄漏 | 独立解码器输出，与编码前的 PCM 比较 |
| 确定性 | 跨平台、跨切分的逐字节比较 | macOS arm64 与 Linux x86_64 的实际输出 |
| 播放 | 指定播放器、版本和模式是否出声 | 实际播放，与音质分开判定 |

原则：

- **独立依据优先。** 仅用同源编解码往返不能证明正确性。
- **按已知延迟对齐。** 不用互相关搜索，以免掩盖时间错误。
- **门限先于结果。** 正式输入与开发输入分开，冻结门限和候选后再运行。
- **拒绝也要核对。** 超预算的配置须在两个平台的同一帧以相同原因失败，且不留下文件。被拒绝的组不计入音质。
- **负对照须能检出。** 交换声道、错位采样或跳过过渡等人为错误必须被对应的检查发现。

## 参考工具

| 工具 | 用途 | 说明 |
| --- | --- | --- |
| Dolby Reference Player 4.3.0.19350 | 两种封装的渲染输出、播放兼容性 | 专有软件，本仓库不分发 |
| [ICLForge](https://github.com/iainchesworthlabs/iclforge) `5b4d9cd` | 核心和对象 PCM、元数据更新 | 对象身份与逐对象 SNR 的主要依据 |
| Librempeg | 单声道与声道式 5.1 | 不用于 A-JOC |
| ffprobe、GPAC、Bento4、MediaInfo | MP4、`dac4`、布局和等级读回 | 各记录标明版本 |
| [MacinDecode-AC4-Core](https://github.com/SakuzyPeng/MacinDecode-AC4-Core) | 结构与 PCM 的交叉验证 | 只作补充，不单独作为通过依据 |

实解结论只适用于记录中的版本、输出布局和模式。

## 时间对齐

| 输出 | 输入采样 0 的位置 |
| --- | ---: |
| DRP 解码 MP4 | 0 |
| DRP 解码未裁剪同步帧 | 3392 |
| ICLForge 的 A-JOC 对象 PCM | 3361 |
| Librempeg 解码未裁剪的单声道同步帧 | 2625 |

延迟的组成见[架构设计](ARCHITECTURE.md#5-时间模型)。

## 复跑

历史记录连同脚本保留验收时的接口和命令。复跑时请使用对应提交的完整源码树（包括 `tools/`）。改名之前的最后一份工具集在 `b92068b`。

多数记录附有脚本，命令写在各自的 README 中。复跑通常需要：

- 本地生成的[规范码表](DEVELOPMENT.md#规范码表)和 release 例程
- 记录指定版本的外部解码器，部分探针须从其源码构建
- NumPy、SciPy、SoundFile 等 Python 库

部分输入来自外部样本或本地保存的历史产物，仓库只登记哈希和生成方式，这些项目无法仅凭本仓库逐数复算。由脚本生成输入的记录不受此限制。

验证脚本依赖断言，不能用 `python -O` 运行。

## 记录索引

目录名末尾通常是当时的提交短哈希。公开前整理过提交历史，记录中的哈希与现有提交的对应关系见[提交对照表](verification/commit-map.md)。

| 阶段 | 记录 |
| --- | --- |
| M1 | [瞬态与互操作复核](verification/m1-followup-0d46b9b/README.md) |
| M2 | [短片、随机访问与对象语法复核](verification/m2-followup-52e031c/README.md) |
| 声道式 5.1 | [音频验收](verification/five-one-audio-1ba0292.json) · [LFE 边界复测](verification/five-one-followup-52e031c/README.md) |
| M3 | [电平](verification/m3-levels-56aff5b.json) · [静态核心复核](verification/m3-followup-52e031c/README.md) |
| M4 | [M4-1](verification/m4-1-b599520.json) · [M4-2](verification/m4-2-c7d5331.json) · [核心网格坐标](verification/m4-core-grid-11a43f0.json) |
| M5 | [跨平台与结构](verification/m5-acceptance-66e08f5/summary.json) · [音质与 trim](verification/m5-quality-trim-ccc6717/summary.json) · [起播、编辑与路由](verification/m5-routing-52e031c/README.md) |
| M6 | [验收](verification/m6-acceptance-863bd0f/README.md) · [码率读数、起音与声道分配](verification/m6-cbr-followup-44a1569/README.md) · [共享声道与频带损失](verification/m6-shared-allocation-52e031c/README.md) |
| M7-1 | [显式参数验收](verification/m7-1-b07e7f2/README.md) · [自动选带](verification/m7-auto-760baa8/README.md) · [补充验证](verification/m7-followup-8b1995b/README.md) |
| M7-2 | [跨帧编码验收](verification/m7-2-acceptance-26df4ba/README.md) · [起播与稀疏矩阵复测](verification/m7-2-fixes-558bc3d/README.md) · [字节统计](verification/m7-2-bytes-9651b5e/README.md) |
| M8 | [验收总表](verification/m8-acceptance-ee91e76/README.md) · [播放复核](verification/m8-review-fixes/README.md) · [M8-7 探针复现](verification/m8-7-replay-fca8756/README.md) |
| M8 字节统计 | [M8-1](verification/m8-1-bytes-ce2a3a5/README.md) · [M8-2](verification/m8-2-bytes-a6c311b/README.md) · [M8-3](verification/m8-3-bytes-929f7fc/README.md) · [M8-4](verification/m8-4-bytes-2a9f23e/README.md) · [M8-5](verification/m8-5-bytes-cbfacab/README.md) · [M8-6](verification/m8-6-bytes-df1b989/README.md) · [M8-7](verification/m8-7-bytes-fca8756/README.md) |
| M9 | [实现与验收](verification/m9/README.md) · [240 组明细](verification/m9/results.csv) |

其余受控码流和早期试验由对应 ADR 引用，文件都在 [`docs/verification/`](verification/)。
