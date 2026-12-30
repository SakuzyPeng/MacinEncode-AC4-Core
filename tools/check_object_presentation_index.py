#!/usr/bin/env python3
"""用 pymediainfo 7.0.1 复跑 ADR-0004 的单对象首帧索引变异。"""

import argparse
import hashlib
import re
from pathlib import Path
from tempfile import TemporaryDirectory

from pymediainfo import MediaInfo


def read_fixture(path: Path, *expected_hashes: str) -> bytes:
    data = path.read_bytes()
    if hashlib.sha256(data).hexdigest() not in expected_hashes:
        raise ValueError(f"{path} 与 ADR-0004 的 single 场景哈希不符")
    return data


def crc16(data: bytes) -> int:
    """AC41 的 CRC-16，TS103190-1:v1.4.1:G.4.2。"""
    crc = 0
    for byte in data:
        crc ^= byte << 8
        for _ in range(8):
            feedback = 0x8005 if crc & 0x8000 else 0
            crc = ((crc << 1) & 0xffff) ^ feedback
    return crc


def check_trace(path: Path, expected: tuple[int, ...]) -> None:
    trace = MediaInfo.parse(
        str(path), output="TEXT", parse_speed=1.0, mediainfo_options={"Details": "1"}
    )
    counters = [int(value) for value in re.findall(r"\bsequence_counter:\s+(\d+)", trace)]
    if counters != list(range(50)):
        raise ValueError(f"{path.name}: 未完整读回 0–49 帧")
    toc = trace.partition("raw_ac4_toc")[2].partition("substream_index_table")[0]
    indices = tuple(map(int, re.findall(r"\bsubstream_index:\s+(\d+)", toc)))
    if indices != expected:
        raise ValueError(f"{path.name}: 预期 {expected}，实际读到 {indices}")
    result = "索引正确" if indices == (2, 1, 0) else "检出索引错配"
    print(f"{path.name}: presentation、OAMD、音频索引 {indices}，外部字段检查{result}")
    if "Size is wrong" in trace:
        print("  MediaInfoLib: Size is wrong")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path, help="含 single.ac4 和 single.mp4 的目录")
    directory = parser.parse_args().directory
    sync = read_fixture(
        directory / "single.ac4", "0a25f2f945f63f05ea4f1bf66c5dacf8bf75171edd30baab3f19948d0a70704f"
    )
    mp4 = read_fixture(
        directory / "single.mp4",
        # ADR-0004 的历史样本。
        "a5d40ceb471935c39ea16f7b2e8da639fcdf08932a54eb01c9f959835c829366",
        # 按 ADR-0006 重新生成的样本。
        "fa4d1e37bf409e4befb9cca4ce9c1011c9a30344534d2d69af5d7bd02228d8de",
    )

    raw_end = 4 + int.from_bytes(sync[2:4], "big")
    raw = sync[4:raw_end]
    # TS103190-2:v1.3.1:6.2.1.12。本夹具的索引在 raw 帧从 0 起的第 55、56 位，原值为 0b10。
    changed = bytearray(raw)
    changed[6] &= 0xfe
    changed[7] |= 0x80
    body = sync[2:4] + changed
    changed_sync = sync[:2] + body + crc16(body).to_bytes(2, "big") + sync[raw_end + 2 :]
    if mp4.count(raw) != 1:
        raise ValueError("无法唯一定位 MP4 中的首个 raw 帧")
    changed_mp4 = mp4.replace(raw, changed, 1)

    with TemporaryDirectory() as temp:
        for suffix, mutated in (("ac4", changed_sync), ("mp4", changed_mp4)):
            check_trace(directory / f"single.{suffix}", (2, 1, 0))
            path = Path(temp) / f"index-1.{suffix}"
            path.write_bytes(mutated)
            check_trace(path, (1, 1, 0))


if __name__ == "__main__":
    main()
