"""复现 ADR-0003 的 12 帧静音 MP4，记录 DRP 的编辑区间和实际 PCM 裁剪。"""

import argparse
import os
from pathlib import Path
import re
import struct
import subprocess
from tempfile import TemporaryDirectory

import soundfile as sf

from common import DRP_OPTIONS, HOP, RATE, save, sha


def edit(base, delay, length):
    data = bytearray(base)
    for box, offset, value in [(b"mvhd", 20, length), (b"tkhd", 24, length),
                               (b"elst", 12, length), (b"elst", 16, delay)]:
        assert data.count(box) == 1
        struct.pack_into(">I", data, data.index(box) + offset, value)
    return data


def read_edit(base, delay, length, tmp):
    mp4, wav = tmp / "edit.mp4", tmp / "out.wav"
    mp4.write_bytes(edit(base, delay, length))
    dump = subprocess.check_output(["mp4dump", "--verbosity", "3", mp4], text=True)
    assert int(re.search(r"entry/segment duration = (\d+)", dump)[1]) == length
    assert int(re.search(r"entry/media time = (\d+)", dump)[1]) == delay
    categories = ("qtdemux", "audiodecoder", "audio")
    env = dict(os.environ, GST_DEBUG=",".join(f"{c}:6" for c in categories),
               QT_LOGGING_RULES="\n".join(f"{c}.debug=true" for c in categories),
               GST_DEBUG_NO_COLOR="1")
    log = subprocess.check_output(["drp", *DRP_OPTIONS, "--audio-out-file", wav, mp4],
                                  env=env, cwd=tmp, stderr=subprocess.STDOUT, text=True, timeout=60)
    assert "EoS detected" in log and "[ERROR]" not in log
    segment = re.search(r"created segment 0 .*?media_start (\S+) \((\d+)\) , media_stop (\S+)", log)
    assert int(segment[2]) == delay
    pushed_bytes = list(map(int, re.findall(r"audiodecoder: pushing buffer of size (\d+)", log)))
    # 六路各 4 字节的解码缓冲随后转为 PCM16。逐块合计与实际 WAV 样本数交叉核对。
    assert all(n % 24 == 0 for n in pushed_bytes)
    pushed = [n // 24 for n in pushed_bytes]
    info = sf.info(wav)
    assert info.samplerate == RATE and info.channels == 6 and info.frames == sum(pushed)
    trims = [[int(start), int(size)] for start, size in re.findall(r"audio: trim (\d+) size (\d+)", log)]
    return dict(delay=delay, length=length, output=info.frames, media_start=segment[1],
                media_stop=segment[3], pushed_samples=pushed, trimmed_start_and_kept=trims)


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("examples", type=Path)
    p.add_argument("out_json", type=Path)
    args = p.parse_args()
    with TemporaryDirectory(dir=args.out_json.parent) as work:
        tmp = Path(work).resolve()
        subprocess.run([args.examples.resolve() / "m1_silent", tmp, "12", "0"], check=True)
        assert sha((tmp / "m1_silent.ac4").read_bytes()) == "2df01a8e8aacd41b348fbae9ed12d89370f241184061c228193040f9c9c6e217"
        base = (tmp / "m1_silent.mp4").read_bytes()
        grid = {(d, n) for d in (999, 1000, 1001, 1002, 3391, 3392, 3393) for n in (2048, 2049, 2050)}
        grid.update((3392, n) for n in (1, 2, 3, 63, 64, 65, 703, 704, 705, 4095, 4096, 4097))
        rows = [read_edit(base, d, n, tmp) for d, n in sorted(grid)]
        save(args.out_json, dict(raw_samples=12 * HOP, cases=rows))
