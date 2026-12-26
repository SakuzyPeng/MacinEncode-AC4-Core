"""复现 M9-10 的 34 对原始封装，另测 1/3 倍频程、起音和停音误差。"""

import argparse
import gzip
import json
from pathlib import Path
from tempfile import TemporaryDirectory

import numpy as np
from audit import Spec, minimum
from batch import serialize
from measure import Tools, run_scene
from quality import CENTERS, band_errors
from routing import scene


def timing(source, decoded, amp):
    # 相对原始标记幅度的 1% 仅用于定位首末采样，不作为质量门限。
    def extent(x):
        active = np.flatnonzero(abs(x) >= amp / 100)
        return int(active[0]), int(active[-1])

    ref = extent(source)
    found = extent(decoded)

    def error(window):
        x = source[window]
        y = decoded[window]
        return float(10 * np.log10(np.sum((y - x) ** 2) / np.sum(x**2)))

    return {
        "original": ref,
        "decoded": found,
        "onset_error": found[0] - ref[0],
        "offset_error": found[1] - ref[1],
        "before_peak": float(max(abs(decoded[:8192]))),
        "after_peak": float(max(abs(decoded[20480:]))),
        "onset_error_energy_db": error(slice(6144, 10240)),
        "offset_error_energy_db": error(slice(18432, 22528)),
    }


def measure(tools, work, key, record):
    width, kbps, kind = key.split("-", 2)
    width, kbps = int(width), int(kbps)
    voices, _, levels = scene(width, kind)
    spec = Spec(width, 2, minimum(width, 2), rate=kbps, bands=7, linked=True)
    args = ["--sparse", "--absent", "--time-diff", "--oamd-reuse", "--iframe-interval", "4"]
    if kind in ("onset", "jump"):
        args += ["--smoothing", "3", "--two-points"]
    pair = {}
    for name in ("fixed", "adaptive"):
        flags = args + (["--adaptive-downmix"] if name == "adaptive" else [])
        with TemporaryDirectory(dir=work) as td:
            found, (_, objects), _ = run_scene(tools, Path(td), voices, spec, flags, playback=False)
        for field in ("hashes", "entries", "core_sha256", "objects_sha256"):
            assert found[field] == record[name][field]
        measurements = {"third_octave_db": []}
        for v, out in zip(voices, objects, strict=True):
            src = v.signal.astype("<f4").astype(float)
            measurements["third_octave_db"].append(band_errors(src, out.astype(float)))
        if kind == "onset":
            measurements["timing"] = timing(voices[1].signal, objects[1].astype(float), levels[1])
        pair[name] = measurements
    return pair


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    for name in ("encoder", "linux", "probe", "cold", "work", "output"):
        p.add_argument(name, type=lambda x: Path(x).resolve())
    a = p.parse_args()
    tools = Tools(a.encoder, a.linux, a.probe, a.cold)
    records = json.loads(Path(__file__).with_name("routing.json").read_text())
    assert len(records) == 34
    result = {"centers_hz": [float(x) for x in CENTERS], "pairs": {}}
    for key, record in records.items():
        result["pairs"][key] = measure(tools, a.work, key, record)
        print(key, flush=True)
    a.output.write_bytes(gzip.compress(serialize(result).encode(), mtime=0))
