"""从 M4 登记过的外部样本和 M8 码流独立验证 M9 探针。"""

import argparse
import json
from pathlib import Path
from tempfile import TemporaryDirectory

import numpy as np
from audit import HISTORY, Spec, coordinates, inspect, packets, pcm, save, sha
from reference import probe_matrix
from structure import demux


def corpus(probe, root, tmp):
    records = json.loads((HISTORY / "m4-controls-6a9f915.json").read_text())["dolby_corpus"]
    rows = {}
    for cfg in records:
        name = Path(cfg["name"])
        path = root / name.parent / "encoded" / name.name
        data = path.read_bytes()
        assert sha(data) == cfg["sha256"]
        raw = demux(path, data)
        stream = packets(probe, raw, prefix=tmp / "decoded")
        coordinates(stream)
        assert all(
            (t.width, t.objects, t.level, t.lfe)
            == (cfg["fullband_core"], cfg["fullband_upmix"], cfg["md_compat"], cfg["lfe"])
            for t in stream
        )
        rows[cfg["name"]] = {
            "frames": len(raw),
            "entries": sum(t.entry for t in stream),
            "core": stream[0].width,
            "substreams": stream[0].streams,
            "columns": sum(sum(int(event[0] >= t.lfe) for event in t.core) for t in stream),
        }
    return rows


def baseline(probe, archive, tmp):
    rows = {}
    known = json.loads((HISTORY / "m8-acceptance-ee91e76/cross.json").read_text())["cases"]
    for mode in ("simple", "aspx"):
        for n, lfe in [(1, False), (24, False), (1, True)]:
            key = f"anchors-{mode}{'-lfe' if lfe else ''}-0-b23-base-n{n}-m0"
            path = archive / key / ("with-low.ac4" if lfe else "scene.ac4")
            for ext, digest in known[key]["hashes"].items():
                assert sha(path.with_suffix(ext).read_bytes()) == digest
            raw, entries, _ = inspect(probe, path, Spec(5, 5, 1, mode=mode, linked=n > 1, lfe=lfe), tmp / key)
            core = pcm(tmp / key, 5 + int(lfe), len(raw))[int(lfe) :]
            freqs = [750, 2250, 4500, 7500, 12000]
            window = core[:, 3361 + 12000 : 3361 + 36000]
            matrix, errors = probe_matrix(window, freqs)
            assert not errors and np.max(abs(20 * np.log10(np.diag(matrix) / 0.125))) <= 0.10
            swapped = window.copy()
            swapped[[0, 4]] = window[[4, 0]]
            assert probe_matrix(swapped, freqs)[1] == [0, 4]
            rows[key] = {
                "sha256": sha(path.read_bytes()),
                "frames": len(raw),
                "entries": len(entries),
                "core_pcm": sha(core.tobytes()),
                "swap_rejected": [0, 4],
                "max_level_error_db": float(np.max(abs(20 * np.log10(np.diag(matrix) / 0.125)))),
            }
    return rows


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("probe", type=Path)
    p.add_argument("vectors", type=Path)
    p.add_argument("m8_mac", type=Path)
    p.add_argument("output", type=Path)
    args = p.parse_args()
    with TemporaryDirectory() as tmp:
        rows = baseline(args.probe, args.m8_mac, Path(tmp))
        other = corpus(args.probe, args.vectors, Path(tmp))
        assert sum(row["frames"] for row in other.values()) == 1140
        assert sum(row["columns"] for row in other.values()) == 10252
        save(args.output, {"m8": rows, "external": other})
