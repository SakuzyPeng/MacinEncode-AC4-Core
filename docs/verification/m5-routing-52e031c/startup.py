"""逐条比较 M5 带 LFE 码流在零、一、二帧预卷下的 5.1 PCM。"""

import argparse
from concurrent.futures import ThreadPoolExecutor
import json
from pathlib import Path
from tempfile import TemporaryDirectory

import numpy as np

from common import (MANIFEST, OBJECT_COUNTS, SILENT_FULLBAND, VERIFICATION, difference, pcm_hash,
                    preroll, program, read_track, render, save, write_sync)

HISTORY = json.loads((VERIFICATION / "m5-quality-trim-ccc6717/cold-start.json").read_text())["cases"]


def measure(source, row, tmp):
    stem, packets, samples = read_track(source, row)
    name, codec, cap = row["scene"], row["mode"], row["ceiling"]
    old = HISTORY.get(f"{name}-{codec}-{cap}")
    sources = [stem.with_suffix(".ac4")]
    for lead in (1, 2):
        sources.append(write_sync(tmp / f"lead-{lead}.ac4", preroll(packets, lead)))
    result = dict(scene=name, codec=codec, ceiling=cap, samples=samples)
    for mode in ("core", "objects"):
        cold, one, two = [program(src, tmp, mode, len(packets), lead, samples)
                          for lead, src in enumerate(sources)]
        edited = render(stem.with_suffix(".mp4"), tmp, mode, samples)
        if old:
            assert pcm_hash(cold) == old[mode]["sync"]["program_pcm16le_sha256"]
            assert pcm_hash(edited) == old[mode]["mp4"]["program_pcm16le_sha256"]
            assert pcm_hash(two) == old["core"]["sync"]["program_pcm16le_sha256"]
        if name in SILENT_FULLBAND:
            assert np.any(two[:, 3]) and not np.any(np.delete(two, 3, axis=1))
        result[mode] = dict(cold_sync=difference(cold, two), cold_mp4=difference(edited, two),
                            one_frame=difference(one, two), two_frame_pcm16le_sha256=pcm_hash(two))
    return result


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("streams", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("--jobs", type=int, default=3)
    args = parser.parse_args()
    source = args.streams.resolve()
    rows = [r for r in MANIFEST if r["scene"] in SILENT_FULLBAND or r["scene"] in OBJECT_COUNTS]
    assert len(rows) == 32

    def run(row):
        with TemporaryDirectory(dir=args.output.resolve().parent) as tmp:
            return measure(source, row, Path(tmp))

    with ThreadPoolExecutor(max_workers=args.jobs) as pool:
        data = list(pool.map(run, rows))
    save(args.output, data)
