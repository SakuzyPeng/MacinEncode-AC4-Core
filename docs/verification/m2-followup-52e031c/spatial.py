"""保留双对象的音频载荷，只改变有声对象的宽度或 bed 扬声器分配。"""

import argparse
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory

import numpy as np

from common import Bits, DELAY, FILL, FORGE_DELAY, HOP, encode, forge, packed, render, save, sha


def dynamic(x, width=()):
    # 一个独立块，活动，0 dB，标准精度前墙位置，区域取缺省，无附加元数据。
    bits = "01" + f"{x:06b}" + "000000" + "10000" + "1"
    if not width:
        return bits + "10"
    # TS103190-2:v1.3.1:6.2.8.7，只发 group_other_mask 的宽度组。
    return bits + "0" + "0001" + str(int(len(width) == 3)) + "".join(f"{w:05b}" for w in width) + "0"


def frame(raw, k, width, bed):
    prefix, _, subs, fill = FILL.split(raw, "m2", k)
    timing = "11001" + "0" + "001" + "000000" + "00"
    second = dynamic(62)
    assert not fill and prefix[18] == "1" and subs[2] == packed(timing + dynamic(31) + second)
    if bed is None:
        first = dynamic(31, width)
    else:
        # 双对象基线末尾为两个直接子流的 info 和 b_content_type。只替换第一个 info。
        suffix = "00011000100" + "00011000101" + "0"
        assert prefix.endswith(suffix)
        # n_objects_code=1；非动态、带 bed、bed_start，按表 64 的 17 位掩码分配扬声器。
        # 数组下标 0 最先发送，表中的数组下标 16-i 位于 17 位整数的 bit i。
        info = "0001" + "01101" + f"{1 << bed:017b}" + "00100"
        prefix = prefix[:-len(suffix)] + info + suffix[11:]
        first = "010"  # 非动态对象只有活动、缺省基本属性和附加数据标志
    subs[2] = packed(timing + first + second)
    return FILL.make_toc(prefix, list(map(len, subs))) + b"".join(subs)


def geometry(encoder, probe, drp, tmp):
    # 在第 5 帧内从左前移到右前。保留 u=0 的绝对初值，只给后续位置块写入时长。
    k = 5
    start = (k - 1) * HOP + 512
    dc = np.full(12 * HOP, 8192, dtype="<i2")
    result = {}
    for name, targets in (("L-R", [1]), ("L-C-R", [0, 1])):
        meta = ["position -1 1 0"] + [f"event {start + 256 * i} 0 position {x} 1 0"
                                      for i, x in enumerate(targets)]
        _, frames = encode(encoder, tmp, name, [dc, np.zeros_like(dc)], [meta, ["position 1 1 0"]])
        prefix, _, subs, fill = FILL.split(frames[k], "m2", k)
        b = Bits(subs[2])
        b.expect((6, 0b110010), (3, len(targets) + 1), (6, 0), (2, 0))
        assert prefix[18] == "1" and fill == 0
        timing = b.text[:b.pos]
        for i in range(len(targets)):
            factor = 16 + i * 8
            b.expect((6, factor), (2, 0))
            timing += f"{factor:06b}" + ("01" if len(targets) == 1 else "110" + f"{256:011b}")
        # R=512 与跳变码同宽，两次显式 R=256 合计多 24 位，保留原有属性和尾部补位。
        assert (len(timing) - b.pos) % 8 == 0
        subs[2] = packed(timing + b.text[b.pos:])
        frames[k] = FILL.make_toc(prefix, list(map(len, subs))) + b"".join(subs)
        media = tmp / f"{name}-ramp.ac4"
        media.write_bytes(b"".join(map(FILL.sync, frames)))
        assert FILL.raw_packets(media.read_bytes()) == frames
        ess, mix, events, positions = forge(probe, tmp, frames, 2)
        y = start + FORGE_DELAY
        changes = [(int(row[2]) - y, int(row[3])) for row in events if row[1] == "0" and int(row[3])]
        assert changes == ([(0, 512)] if len(targets) == 1 else [(0, 256), (256, 256)])
        actual_x = [float(row[3]) for row in positions if row[1] == "0" and y <= int(row[2]) < y + 512]
        assert actual_x == [(x + 1) / 2 for x in targets]
        indices = [y + 127, y + 255, y + 383]
        assert np.min(np.abs(ess[indices, 0])) > 0.1
        gains = mix[indices, 2].astype(np.float64) / ess[indices, 0]
        row = dict(ac41_sha256=sha(media.read_bytes()), forge_centre_gain_at_steps_128_256_384=gains.tolist())
        for mode in ("default", "objects"):
            pcm = render(drp, media, mode)
            window = pcm[start + DELAY - HOP:start + DELAY + 2 * HOP, 2]
            row[mode + "_centre_peak"] = int(np.abs(window.astype(np.int32)).max())
        result[name] = row
    return result


def run(encoder, probe, object_probe, drp, tmp):
    n = 12 * HOP
    period = np.arange(n) % 64
    full = ((4 * np.abs(period - 32) - 64) * 128).astype("<i2")
    _, base = encode(encoder, tmp, "centre", [full, np.zeros_like(full)],
                     [["position 0 1 0"], ["position 1 1 0"]])
    rows, states = {}, {}
    ref_ess = None
    for name, width, bed in (("point", (), None), ("width0", (0,), None),
                             ("width15", (15,), None), ("width16", (16,), None),
                             ("width31", (31,), None), ("xyz16", (16, 16, 16), None),
                             ("x16", (16, 0, 0), None), ("bed-C", (), 2), ("bed-Ls", (), 4)):
        frames = [frame(raw, k, width, bed) for k, raw in enumerate(base)]
        if name == "point":
            assert frames == base
        path = tmp / f"{name}.ac4"
        path.write_bytes(b"".join(map(FILL.sync, frames)))
        assert FILL.raw_packets(path.read_bytes()) == frames
        ess, mix, _, _ = forge(probe, tmp, frames, 2)
        if ref_ess is None:
            ref_ess = ess
        assert np.array_equal(ess, ref_ess)
        modes = {"forge": mix}
        for mode in ("default", "objects"):
            modes[mode] = render(drp, path, mode)
        states[name] = modes
        report = subprocess.check_output([object_probe, "inspect", tmp / "frames.bin"], text=True)
        records = [tuple(map(float, line.split())) for line in report.splitlines()]
        assert len(records) == len(frames) and len(set(records)) == 1
        speaker, *observed = records[0]
        assert speaker == (-1 if bed is None else bed)
        widths = (width * 3 if len(width) == 1 else width) or (0, 0, 0)
        assert np.allclose(observed, np.array(widths) / 31, rtol=0, atol=1e-15)
        row = dict(ac41_sha256=sha(path.read_bytes()), speaker=int(speaker), decoded_width=observed)
        for mode, pcm in modes.items():
            steady = pcm[6 * HOP:10 * HOP].astype(np.float64)
            row[mode] = dict(rms=np.sqrt(np.mean(steady**2, axis=0)).round(6).tolist(),
                             full_changed_from_point=int(np.count_nonzero(pcm != states["point"][mode])))
        rows[name] = row
    comparisons = {}
    for a, b in (("point", "width0"), ("width15", "width16"), ("width16", "xyz16"),
                 ("width16", "x16"), ("point", "bed-C"), ("point", "bed-Ls")):
        comparisons[a + "/" + b] = {mode: int(np.count_nonzero(pcm != states[b][mode]))
                                     for mode, pcm in states[a].items()}
    return dict(streams=rows, full_output_different_values=comparisons,
                geometry=geometry(encoder, probe, drp, tmp))


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("encoder", type=Path)
    p.add_argument("forge_probe", type=Path)
    p.add_argument("object_probe", type=Path)
    p.add_argument("out", type=Path)
    p.add_argument("--drp", default="drp")
    args = p.parse_args()
    with TemporaryDirectory(dir=args.out.parent) as work:
        save(args.out, run(args.encoder.resolve(), args.forge_probe.resolve(),
                           args.object_probe.resolve(), args.drp, Path(work).resolve()))
