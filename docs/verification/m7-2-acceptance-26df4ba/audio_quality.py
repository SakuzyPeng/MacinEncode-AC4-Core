"""测量跨帧 CBR 的核心与对象信噪比、逐对象 1/3 倍频程误差和路由分离回归。"""

import argparse
from concurrent.futures import ThreadPoolExecutor
from itertools import product
from pathlib import Path
from tempfile import TemporaryDirectory

import numpy as np

from matrix import Case, MODES, matrix
from quality import CENTERS, SPEAKERS, band_errors, references, snr
from verify import FILL, FIXES, media, save, sha


def measure(c, args, tmp):
    files = media(args.work / "mac" / c.key)
    raw = FILL.raw_packets(files[".ac4"].read_bytes())
    count = c.objects + c.lfe
    report = FILL.iclforge(raw, tmp, count)
    objects = np.fromfile(tmp / "icl.ess", dtype="<f4").reshape(len(raw), count, 2048)
    if c.scene in ("panned", "panned-solo"):
        weak = objects[:, int(c.lfe), :].reshape(-1)[16384:32768]
        return dict(weak_steady_sha256=sha(weak.tobytes()))
    pcm = FIXES.drp_pcm(files[".ac4"], tmp, "core")
    assert len(pcm) == (len(raw) + 2) * 2048
    core = pcm[3392 : 3392 + c.samples].astype(float).T / 32768
    ess = objects.transpose(1, 0, 2).reshape(count, -1)[int(c.lfe):, 3361 : 3361 + c.samples]
    ref, downmix = references(args.inputs, c.scene)
    assert ess.shape == ref.shape and core.shape == (6, c.samples)
    scores = [snr(a, b) for a, b in zip(ref, ess, strict=True)]
    return dict(mean_db=float(np.mean(scores)), minimum_db=min(scores), object_snr_db=scores,
                core_snr_db={name: snr(a, core[channel]) for (name, channel), a in zip(SPEAKERS, downmix, strict=True)
                             if np.any(a)},
                object_third_octave_db=[band_errors(a, b) for a, b in zip(ref, ess, strict=True)],
                drp_core_sha256=sha(pcm.astype("<i2", copy=False).tobytes()),
                forge_objects_sha256=report["essence_f32le_sha256"])


def main():
    p = argparse.ArgumentParser(description=__doc__)
    for name in ("work", "inputs", "forge"):
        p.add_argument(name, type=lambda s: Path(s).resolve())
    p.add_argument("--jobs", type=int, default=3)
    args = p.parse_args()
    FILL.FORGE = args.forge
    cases = [c for c in matrix() if (c.kbps and c.scene in ("noise15", "noise5", "shared", "event5", "event15", "transition"))
             or c.scene in ("panned", "panned-solo")]

    def check(c):
        with TemporaryDirectory(dir=args.work) as wd:
            return c.key, measure(c, args, Path(wd))

    with ThreadPoolExecutor(args.jobs) as jobs:
        rows = dict(jobs.map(check, cases))
    routed = 0
    for c in cases:
        if c.scene == "panned":
            solo = Case("panned-solo", c.mode, c.lfe, bands=c.bands)
            assert rows[c.key] == rows[solo.key], c.key
            routed += 1
    gates = {}
    for mode, lfe, rate, bands in product(MODES, (False, True), (128, 256, 768), (12, 7)):
        scenes = {}
        for scene in ("noise15", "shared", "event5" if rate == 128 else "event15"):
            ref = rows[Case(scene, mode, lfe, rate, 23).key]
            row = rows[Case(scene, mode, lfe, rate, bands).key]
            scenes[scene] = dict(mean_delta_db=row["mean_db"] - ref["mean_db"],
                                 minimum_delta_db=row["minimum_db"] - ref["minimum_db"])
        gates[f"{mode}{'-lfe' if lfe else ''}-{rate}-b{bands}"] = dict(
            passes=all(v["mean_delta_db"] > 0 and v["minimum_delta_db"] >= 0 for v in scenes.values()), scenes=scenes)
    save(args.work / "quality.json", dict(centers_hz=CENTERS.tolist(), routes_matched=routed, gates=gates, tracks=rows))


if __name__ == "__main__":
    main()
