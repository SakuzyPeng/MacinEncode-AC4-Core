"""沿用 M8 的平面拥挤标记。同码率分开比较核心路数、参数带数及自适应分配。"""

import argparse
import itertools
import json
from pathlib import Path
from tempfile import TemporaryDirectory

import numpy as np
import soundfile as sf
from audit import HISTORY, save, sha
from materials import RATE, Voice
from measure import Tools, encode_both, markers
from selection import WIDTHS, details

POSITIONS = ((-1, 1, 0), (1, 1, 0), (0, 1, 0), (-1, 0, 0), (1, 0, 0))


def check(tools, root, work, count, width, bands, adaptive):
    sources = json.loads((HISTORY / "m8-acceptance-ee91e76/manifest.json").read_text())["inputs_sha256"]
    name = f"tone{count}"
    path = root / name / "scene.txt"
    assert sources[f"{name}/scene.txt"] == sha(path.read_bytes())
    voices = []
    for i in range(count):
        f = path.with_name(f"o{i}.wav")
        assert sources[f"{name}/{f.name}"] == sha(f.read_bytes())
        signal, rate = sf.read(f, dtype="float32")
        assert rate == RATE and len(signal) == 34816
        voices.append(Voice(signal, POSITIONS[i % 5]))
    flags = [
        "--core-channels",
        str(width),
        "--aspx",
        "--cbr",
        "768",
        "--bands",
        str(bands),
        "--iframe-interval",
        "24",
        "--time-diff",
        "--oamd-reuse",
    ]
    if adaptive:
        flags += ["--adaptive-downmix"]
    with TemporaryDirectory(dir=work) as folder:
        tmp = Path(folder)
        log, files = encode_both(tools, path, tmp, [*flags, "--estimate-quality"])
        assert files, log
        row, _, decoded = details(tools, tmp, voices, " ".join(flags), log, files)
        frequencies = 375 + 187.5 * np.arange(count)
        row["markers"] = markers(decoded[:, 8192:24576], frequencies, 0.014, must_match=False)
        assert not row["lost"]
        if width == 5 and bands == 7 and not adaptive:
            import gzip

            old = json.loads(
                gzip.decompress((HISTORY / "m8-acceptance-ee91e76/production.json.gz").read_bytes())
            )
            expected = old[f"{name}-aspx-768-b7-base-n24-m0"]
            assert row["hashes"] == expected["hashes"]
            assert row["markers"]["wrong"] == [
                i for i, o in enumerate(expected["strongest_source_per_object"]) if i != o
            ]
        return row


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    for name in ("encoder", "linux", "probe", "cold", "inputs", "work", "output"):
        p.add_argument(name, type=lambda x: Path(x).resolve())
    a = p.parse_args()
    tools = Tools(a.encoder, a.linux, a.probe, a.cold)
    rows = {}
    for count, bands, n, adaptive in itertools.product([15, 20], [7, 23], WIDTHS, [False, True]):
        key = f"{count}/{bands}/{n}/" + ("adaptive" if adaptive else "fixed")
        row = check(tools, a.inputs, a.work, count, n, bands, adaptive)
        rows[key] = row
        print(key, row["markers"]["wrong"], row["markers"]["max_leak_db"], row["mean"], flush=True)
    save(a.output, rows)
