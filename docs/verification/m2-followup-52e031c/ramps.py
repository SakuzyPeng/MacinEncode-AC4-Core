"""只替换一个共享 OAMD 块的时长，比较表索引、显式值与两个独立渲染器。"""

import argparse
from pathlib import Path
from tempfile import TemporaryDirectory

import numpy as np

from common import Bits, FILL, FORGE_DELAY, HOP, encode, forge, packed, render, save, sha

FRAME = 5
START = (FRAME - 1) * HOP


def table_frame(raw, explicit, index):
    prefix, _, streams, fill = FILL.split(raw, "m2", FRAME)
    assert not fill and prefix[18] == "0"
    b = Bits(streams[2])
    b.expect((5, 0b11001), (1, 0), (3, 1), (6, 0), (2, 3))
    selector = b.pos
    b.expect((1, 0), (11, explicit))
    attributes = b.pos
    for x in (31, 62):
        # 依赖帧的活动、复用、0 dB、绝对位置和缺省组，逐项读到对齐位之前。
        b.expect((1, 0), (1, 0), (1, 1), (3, 0), (6, x), (6, 0), (1, 1), (4, 0), (3, 6))
    assert len(b.text) - b.pos < 8 and not b.text[b.pos:].strip("0")
    streams[2] = packed(b.text[:selector] + "1" + f"{index:04b}" + b.text[attributes:b.pos])
    toc = FILL.make_toc(prefix, list(map(len, streams)))
    new = toc + b"".join(streams)
    assert FILL.split(new, "m2", FRAME)[2] == streams
    return new


def run(encoder, probe, drp, tmp):
    n = 10 * HOP
    channels = [np.full(n, 8192, dtype="<i2"), np.zeros(n, dtype="<i2")]
    cases = {}
    audio = None
    for duration, index in ((256, 3), (1983, None), (1984, None), (2002, 14), (2047, 15)):
        meta = [["position 0 1 0", "gain -inf", f"event {START - 1} {duration} gain 0"],
                ["position 1 1 0"]]
        _, frames = encode(encoder, tmp, f"gain-{duration}", channels, meta)
        immutable = [FILL.split(raw, "m2", k)[2] for k, raw in enumerate(frames)]
        # 所有输入共享逐字节相同的音频与 presentation；唯有第 5 帧的 OAMD 有差异。
        control = [(a, b, None if k == FRAME else o, p) for k, (a, b, o, p) in enumerate(immutable)]
        if audio is None:
            audio = control
        assert audio == control
        cases[f"explicit-{duration}"] = duration, frames
        if index is not None:
            modified = frames.copy()
            modified[FRAME] = table_frame(frames[FRAME], duration, index)
            cases[f"table-{index}"] = 2048 if index == 15 else duration, modified

    readings, outputs = {}, {}
    for name, (duration, frames) in cases.items():
        media = tmp / f"{name}.ac4"
        media.write_bytes(b"".join(map(FILL.sync, frames)))
        assert FILL.raw_packets(media.read_bytes()) == frames
        ess, mix, events, _ = forge(probe, tmp, frames, 2)
        y = START + FORGE_DELAY
        target, = [row for row in events if row[1] == "0" and int(row[2]) == y]
        assert int(target[3]) == duration and float(target[4]) == 0
        assert not any(y < int(row[2]) < y + duration for row in events if row[1] == "0")
        window = slice(y - 1, y + HOP + 1)
        assert np.min(np.abs(ess[window, 0])) > 0.1 and not mix[window, [0, 1, 3, 4, 5]].any()
        gains = mix[window, 2].astype(np.float64) / ess[window, 0]
        expected = np.minimum(np.arange(HOP + 2) / duration, 1.0)
        error = float(np.max(np.abs(gains - expected)))
        assert error < 1e-4
        pcm = {"forge_mix": mix}
        for mode in ("default", "objects"):
            pcm[mode] = render(drp, media, mode)
        outputs[name] = pcm
        readings[name] = dict(ac41_sha256=sha(media.read_bytes()), update=y, reported_ramp=duration,
                              max_gain_error=error, measured_gain_at_step_1024=float(gains[1024]))
    diffs = {}
    for left, right in (("explicit-256", "table-3"), ("explicit-2002", "table-14"),
                        ("explicit-1983", "explicit-1984"), ("explicit-1984", "explicit-2002"),
                        ("explicit-2002", "explicit-2047"),
                        ("explicit-2047", "table-15"), ("table-14", "table-15"), ("table-3", "table-15")):
        diffs[left + "/" + right] = {}
        for mode, a in outputs[left].items():
            b = outputs[right][mode]
            assert a.shape == b.shape
            diff = a.astype(np.float64) - b
            changed = np.flatnonzero(np.any(diff != 0, axis=1))
            diffs[left + "/" + right][mode] = dict(different_values=int(np.count_nonzero(diff)),
                max_abs=float(np.abs(diff).max()), bounds=[int(changed[0]), int(changed[-1])] if len(changed) else [])
    return dict(streams=readings, comparisons=diffs)


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("encoder", type=Path)
    p.add_argument("forge_probe", type=Path)
    p.add_argument("out", type=Path)
    p.add_argument("--drp", default="drp")
    args = p.parse_args()
    with TemporaryDirectory(dir=args.out.parent) as work:
        save(args.out, run(args.encoder.resolve(), args.forge_probe.resolve(), args.drp, Path(work).resolve()))
