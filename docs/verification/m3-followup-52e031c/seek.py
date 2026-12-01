"""在同一条含增益渐变和位置跳变的静态 M3 码流上，从每个 MP4 同步入口独立起播。"""
import argparse
from pathlib import Path
from tempfile import TemporaryDirectory

import numpy as np

from wire import HERE, forge, render, save, sha, sync_file, track
from common import DELAY, FORGE_DELAY, HOP
from replay import load_module
from timing import scene
from check_m2_short_timing import executable

M2 = load_module("m2_cold", HERE.parent / "m2-followup-52e031c/seek.py")


def rendered_difference(cold, linear, start, end, k):
    at = start + DELAY
    ref = linear[at:end + DELAY]
    actual = cold[at - k * HOP:end + DELAY - k * HOP]
    assert len(actual) == len(ref) == end - start
    diff = np.flatnonzero(np.any(actual != ref, axis=1))
    return dict(samples=len(diff), first=int(diff[0]) if len(diff) else None,
                last=int(diff[-1]) if len(diff) else None)


def verify(encoder, trace, probe, drp, tmp):
    impulse = np.zeros(2049, dtype=np.int16)
    impulse[-1] = 26213
    path = scene(encoder, tmp, "short", [(impulse, ["position -1 1 0"])])
    raw, _, _ = track(trace, path)
    obj = forge(probe, tmp, raw, 1)[0][:, 0].astype(float)
    assert np.argmax(abs(obj)) == 2048 + FORGE_DELAY
    calibration = dict(forge_peak=int(np.argmax(abs(obj))), frames=len(raw))
    for core in (False, True):
        x = render(drp, path.with_suffix(".ac4"), core)[:, 0].astype(float)
        peak = int(np.argmax(abs(x))) if x.any() else None
        assert peak == 2048 + DELAY
        calibration["drp_core" if core else "drp_objects"] = dict(peak=peak, abs_max_pcm16=int(max(abs(x))))
    samples = 14 * HOP + 257
    rng = np.random.Generator(np.random.PCG64(20261130))
    noise = rng.integers(-3072, 3073, size=(2, samples), dtype=np.int16)
    sources = [(noise[0], ["position -1 1 0", "gain -6", "event 6142 2047 gain 0"]),
               (noise[1], ["position 1 1 0", "gain -12", "event 14336 0 gain 0", "event 18496 0 position 0 1 0"])]
    for i in range(2, 15):
        hz = (2 * i + 0.5) * 375
        tone = np.rint(256 * np.sin(2 * np.pi * hz * np.arange(samples) / 48000)).astype(np.int16)
        sources.append((tone, ["position 0 1 0", "gain 0"]))
    results = {}
    for count in (2, 15):
        path = scene(encoder, tmp, f"seek-{count}", sources[:count], "ramps r+1")
        sync = path.with_suffix(".ac4")
        raw, parsed, _ = track(trace, path)
        entries = [k for k, f in enumerate(parsed) if f.entry]
        assert sorted(set(range(len(raw))) - set(entries)) == [3, 4]
        ref_ess, ref_mix, _, _ = forge(probe, tmp, raw, count)
        ref_drp = render(drp, sync)
        rows = []
        for k in entries:
            s = max(0, (k - 1) * HOP)
            ess, mix, events, pos = forge(probe, tmp, raw[k:], count)
            for i in range(count):
                if i == 0:
                    x, gain = 0, -6 if s < 6142 else 0
                elif i == 1:
                    x, gain = (1 if s < 18496 else 0.5), (-12 if s < 14336 else 0)
                else:
                    x, gain = 0.5, 0
                assert M2.first_state(events, pos, i) == (FORGE_DELAY - HOP, 0, gain, (x, 0, 0))
            row = dict(frame=k, programme_start=s, samples=max(0, samples - s))
            if s < samples:
                row["ess_equal_from"] = M2.equal_suffix(ess, ref_ess, s, samples, k)
                row["mix_equal_from"] = M2.equal_suffix(mix, ref_mix, s, samples, k)
                clip = tmp / "cold.ac4"
                sync_file(clip, raw[k:])
                row["drp_different"] = rendered_difference(render(drp, clip), ref_drp, s, samples, k)
            rows.append(row)
        # 每一行已经从该入口解码到节目末尾。用各行最后一个不同采样找出覆盖目标后缀的最近入口。
        for row in rows:
            if not row["samples"]:
                continue
            candidates = [r for r in rows if r["frame"] <= row["frame"]]
            preroll = {}
            for field in ("ess_equal_from", "mix_equal_from", "drp_different"):
                for r in reversed(candidates):
                    offset = r[field]
                    if field == "drp_different":
                        offset = 0 if offset["last"] is None else offset["last"] + 1
                    if offset is not None and r["programme_start"] + offset <= row["programme_start"]:
                        preroll[field] = row["frame"] - r["frame"]
                        break
            assert len(preroll) == 3
            row["preceding_frames_for_exact_suffix"] = preroll
        results[count] = dict(ac41_sha256=sha(sync.read_bytes()), mp4_sha256=sha(path.with_suffix(".mp4").read_bytes()),
                              frames=len(raw), dependent=[3, 4], entries=rows)
    return dict(calibration=calibration, samples=samples, streams=results)


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("work", type=Path)
    for tool in ("encoder", "trace", "forge"):
        p.add_argument(tool, type=executable)
    p.add_argument("--drp", type=executable, default="drp")
    a = p.parse_args()
    with TemporaryDirectory(dir=a.work) as tmp:
        save(a.work / "seek.json", verify(a.encoder, a.trace, a.forge, a.drp, Path(tmp).resolve()))
