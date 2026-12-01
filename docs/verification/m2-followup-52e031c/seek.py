"""在每个有节目采样的同步入口新建 ICLForge，一直比较到该节目的最后一个采样。"""

import argparse
from pathlib import Path
from tempfile import TemporaryDirectory

import numpy as np

from common import Bits, FORGE_DELAY, HOP, encode, forge, sample_table, save, sha


def equal_suffix(cold, continuous, start, end, k):
    first = start + FORGE_DELAY
    last = end + FORGE_DELAY
    expected = continuous[first:last]
    actual = cold[first - k * HOP:last - k * HOP]
    assert len(expected) == len(actual) == end - start
    delta = np.any(expected.view("<u4") != actual.view("<u4"), axis=1)
    changed = np.flatnonzero(delta)
    # None 表示到节目末采样仍有差异。0 表示入口所对应的首个节目采样起已相同。
    offset = int(changed[-1]) + 1 if len(changed) else 0
    return offset if offset < len(delta) else None


def first_state(events, positions, obj):
    event = next(row for row in events if int(row[1]) == obj)
    pos = next(row for row in positions if int(row[1]) == obj)
    assert event[:3] == pos[:3]
    return int(event[2]), int(event[3]), float(event[4]), tuple(map(float, pos[3:]))


def run(encoder, probe, tmp):
    impulse = np.zeros(2049, dtype="<i2")
    impulse[2048] = 26213
    _, frames = encode(encoder, tmp, "calibration", [impulse], [["position -1 1 0"]])
    ess, _, _, _ = forge(probe, tmp, frames, 1)
    peak = np.flatnonzero(np.abs(ess[:, 0]) == np.abs(ess[:, 0]).max())
    assert peak.tolist() == [2048 + FORGE_DELAY]
    n = 14 * HOP + 257
    rng = np.random.Generator(np.random.PCG64(20261130))
    sources = rng.integers(-3072, 3073, size=(2, n), dtype=np.int16)
    meta = [["position -1 1 0", "gain -6", "event 6142 2047 gain 0"],
            ["position 1 1 0", "gain -12", "event 14336 0 gain 0", "event 18496 0 position 0 1 0"]]
    results = {}
    for objects in (1, 2):
        for cap in (136, 160):
            name = f"noise-{objects}-{cap}"
            path, frames = encode(encoder, tmp, name, sources[:objects], meta[:objects], cap)
            mp4 = path.with_suffix(".mp4").read_bytes()
            _, entries = sample_table(mp4, len(frames))
            iframes = []
            for k, raw in enumerate(frames):
                b = Bits(raw[:3])
                b.expect((2, 2), (10, k), (1, 0), (1, 1), (4, 13))
                if b.take(1):
                    iframes.append(k)
            assert iframes == entries and sorted(set(range(len(frames))) - set(entries)) == [3, 4]
            ref_ess, ref_mix, _, _ = forge(probe, tmp, frames, objects)
            rows = []
            for k in entries:
                s = max(0, (k - 1) * HOP)
                if s >= n:
                    continue
                ess, mix, events, positions = forge(probe, tmp, frames[k:], objects)
                for obj in range(objects):
                    if obj == 0:
                        gain, x = (-6 if s < 6142 else 0), 0
                    else:
                        gain, x = (-12 if s < 14336 else 0), (1 if s < 18496 else 0.5)
                    assert first_state(events, positions, obj) == (FORGE_DELAY - HOP, 0, gain, (x, 0, 0))
                rows.append(dict(frame=k, programme_start=s, remaining=n - s,
                                 essence_equal_from=equal_suffix(ess, ref_ess, s, n, k),
                                 mix_equal_from=equal_suffix(mix, ref_mix, s, n, k)))
            results[name] = dict(ac41_sha256=sha(path.with_suffix(".ac4").read_bytes()),
                                 mp4_sha256=sha(mp4), frames=len(frames), sync_entries=entries, tested=rows)
    return dict(delay_calibration_peak=int(peak[0]), input_samples=n, streams=results)


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("encoder", type=Path)
    p.add_argument("forge_probe", type=Path)
    p.add_argument("out", type=Path)
    args = p.parse_args()
    with TemporaryDirectory(dir=args.out.parent) as work:
        save(args.out, run(args.encoder.resolve(), args.forge_probe.resolve(), Path(work).resolve()))
