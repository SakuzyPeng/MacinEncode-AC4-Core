"""从正式流独立核对请求的参数字段与实写位数。用逐子带的物理等价索引核对固定量化约简。"""

import argparse
from concurrent.futures import ProcessPoolExecutor
from dataclasses import replace
from functools import partial
import hashlib
from pathlib import Path

from streams import matrix, supplements, save
from readback import FIXES, mapping, media, read_stream, split


def check(c, work, seek):
    folder = work / "mac" / c.key
    if not list(folder.glob("*.ac4")):
        return c.key, None
    raw, entries = FIXES.packets(media(folder))
    fs = read_stream(raw, entries, c, seek)
    opts = c.options.split("+")
    k = next((int(t[1:]) for t in opts if t.startswith("w")), 0)
    starts = (0, 16) if "p" in opts else (0,)
    digests = [hashlib.sha256(), hashlib.sha256()]
    # 这些正式配置只用稠密矩阵；稀疏与缺席见独立受控向量。
    reduced = 0
    fill = core = 0
    for i, f in enumerate(fs):
        p = f.dry
        assert p.decor == k and p.starts == starts and p.ramps == (1,) * len(starts)
        assert all(p.present) and not any(p.masks) and all(v == ("q" in opts) for v in p.coarse)
        for nb, coarse, obj in zip(p.bands, p.coarse, p.rows, strict=True):
            assert nb == c.bands or ("r" in opts and nb < c.bands)
            reduced += nb < c.bands
            for point in obj:
                for ch, lane in enumerate(point):
                    digests[int(ch >= 5)].update(bytes(lane[b] * (2 if coarse else 1) for b in mapping()[nb]))
        _, audio, pres, toc = split(raw[i], i, c, i in entries)
        fill += len(raw[i]) - len(audio) - len(pres) - toc
        core += len(f.core)
    if "r" in opts:
        import re

        diagnostic = (folder / "encoder.log").read_text()
        assert reduced == int(re.search(r"bands reduced in (\d+) object-frames", diagnostic)[1])
    return c.key, dict(
        dry_sha256=digests[0].hexdigest(),
        wet_sha256=digests[1].hexdigest() if k else None,
        reduced_objects=reduced,
        fill_bytes=fill,
        core_bits=core,
    )


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("work", type=lambda s: Path(s).resolve())
    p.add_argument("seek", type=lambda s: Path(s).resolve())
    p.add_argument("--jobs", type=int, default=4)
    args = p.parse_args()
    cases = matrix() | supplements()
    with ProcessPoolExecutor(args.jobs) as pool:
        result = {
            key: r
            for key, r in pool.map(partial(check, work=args.work, seek=args.seek), cases)
            if r is not None
        }
    for c in cases:
        if c.rate or "r" not in c.options.split("+") or c.key not in result:
            continue
        ref = replace(c, options="+".join(i for i in c.options.split("+") if i != "r"))
        if ref.key in result:
            assert result[c.key]["dry_sha256"] == result[ref.key]["dry_sha256"], c.key
    save(args.work / "indices.json", result)
    print(len(result), "tracks")


if __name__ == "__main__":
    main()
