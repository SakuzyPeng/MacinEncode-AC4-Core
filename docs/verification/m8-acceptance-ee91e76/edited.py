"""实际播放每条成功流的编辑后 MP4，独立核对固定量化的 PCM 对照。"""

import argparse
from concurrent.futures import ThreadPoolExecutor
from dataclasses import replace
import json
from pathlib import Path
from tempfile import TemporaryDirectory

import numpy as np

from readback import FIXES, media
from streams import matrix, supplements, save, sha


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("work", type=lambda s: Path(s).resolve())
    p.add_argument("--jobs", type=int, default=5)
    a = p.parse_args()
    cases = matrix() | supplements()

    def render(c):
        folder = a.work / "mac" / c.key
        if not list(folder.glob("*.mp4")):
            return c, None
        path = media(folder)[".mp4"]
        modes = {}
        with TemporaryDirectory(dir=a.work) as wd:
            for mode in ("core", "objects"):
                pcm = FIXES.drp_pcm(path, Path(wd), mode)
                assert pcm.shape == (c.samples, 6), (c.key, mode, pcm.shape)
                modes[mode] = dict(
                    nonzero=int(np.count_nonzero(pcm)), sha256=sha(pcm.astype("<i2", copy=False).tobytes())
                )
        return c, modes

    with ThreadPoolExecutor(a.jobs) as pool:
        result = {c: r for c, r in pool.map(render, cases) if r is not None}
    comparisons = json.loads((a.work / "summary.json").read_text())["fixed_equalities"]
    by_key = {c.key: c for c in result}
    toggles = {"reduce_bands": "r", "two_point_core": "p", "zero_wet": "w2", "coarse_core": "q"}
    for name, keys in comparisons.items():
        for key in keys:
            c = by_key[key]
            ref = replace(c, options="+".join(t for t in c.options.split("+") if t != toggles[name]))
            for mode in ("core",) if name.endswith("_core") else ("core", "objects"):
                assert result[c][mode] == result[ref][mode], (key, ref.key, mode)
    save(a.work / "edited.json", {c.key: r for c, r in result.items()})
    print(len(result), "edited tracks; fixed comparisons pass")


if __name__ == "__main__":
    main()
