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
