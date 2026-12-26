"""严格播放目标复核。按独立实解是否截短、静音或丢失标记生成期望，不从编码器读取门限。"""

import argparse
import gzip
import itertools
import json
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from tempfile import TemporaryDirectory

import numpy as np
from audit import minimum, save, sha
from materials import RATE, Voice, materialize
from measure import Tools, encode_both
from readback import FILL
from selection import WIDTHS, file_hashes
from startup_edges import probe

HERE = Path(__file__).resolve().parent
MIN_PEAK = 32768 * 0.035 * 0.01


def known():
    rows = {}
    for name in ("startup", "startup-edges", "startup-late"):
        data = json.loads(gzip.decompress((HERE / f"{name}.json.gz").read_bytes()))["rows"]
        for key, row in data.items():
            n, a, b, aspx = map(int, key.split("/"))
            if name == "startup":
                length = a
                events = 1 if b else 0
                hashes = row["hashes"]
                passes = all(
                    row["drp"][f"objects/{ext}"]["active_samples"] > 0
                    and row["drp"][f"objects/{ext}"]["length_error"] == 0
                    for ext in (".ac4", ".mp4")
                )
            else:
                length = row["length"]
                events = a - 1
                hashes = {k: v["sha256"] for k, v in row["output"].items()}
                passes = all(state["peak"] >= MIN_PEAK for state in row["output"].values())
            item = (n, length, events, bool(aspx), hashes, passes)
            actual = rows.setdefault(hashes[".ac4"], item)
            assert actual == item
    assert len(rows) == 140
    return list(rows.values())


def check(tools, work, item):
    width, length, count, aspx, hashes, passes = item
    events = tuple((2048 * i + 1, ((1 if i % 2 == 0 else -1), 1, 0)) for i in range(count))
    data = [Voice(0.035 * np.cos(2 * np.pi * 750 * np.arange(length) / RATE), (0, 1, 0), events)]
    md = 4 if width == 11 else minimum(width, 1)
    opts = ["--core-channels", str(width), "--iframe-interval", "24", "--md-compat", str(md)]
    if aspx:
        opts += ["--aspx"]
    with TemporaryDirectory(dir=work) as folder:
        tmp = Path(folder)
        path = materialize(tmp / "input", data)
        standard = tmp / "standard"
        standard.mkdir()
        _, original = encode_both(tools, path, standard, opts)
        assert file_hashes(original) == hashes
        log, files = encode_both(tools, path, tmp, [*opts, "--playback", "drp-objects"])
        assert bool(files) == passes, (item, log[:400])
        if files:
            assert file_hashes(files) == hashes
            return "accepted"
        if length % 32:
            assert "truncates the MP4" in log, log
            return "duration"
        assert "startup" in log and "independent frame" in log, log
        return "startup"


def third(tools, work, case):
    n, aspx, tail = case
    row = probe(tools, work, (n, 3, tail, aspx))
    hashes = {k: v["sha256"] for k, v in row["output"].items()}
    passed = all(v["peak"] >= MIN_PEAK for v in row["output"].values())
    row["decision"] = check(tools, work, (n, row["length"], 2, aspx, hashes, passed))
    return f"{n}/{int(aspx)}/{tail}", row


def lengths(tools, work, config):
    width, extra = config
    length = 2048 + extra
    data = [Voice(0.035 * np.cos(2 * np.pi * 750 * np.arange(length) / RATE), (0, 1, 0))]
    md = 4 if width == 11 else minimum(width, 1)
    with TemporaryDirectory(dir=work) as folder:
        tmp = Path(folder)
        path = materialize(tmp / "input", data)
        opts = ["--core-channels", str(width), "--md-compat", str(md)]
        _, original = encode_both(tools, path, tmp, opts)
        signal, status = FILL.drp_pcm(original[".mp4"], tmp, "ajoc", "objects")
        assert status["eos"] and status["crc_report_no"] and not status["error_lines"]
        assert len(signal) == 2048 and signal.any()
        sub = tmp / "strict"
        sub.mkdir()
        log, files = encode_both(tools, path, sub, opts + ["--playback", "drp-objects"])
        assert files is None and "truncates" in log
        return f"{width}/{length}", {
            "count": len(signal),
            "error": log,
            "mp4": sha(original[".mp4"].read_bytes()),
        }


if __name__ == "__main__":
    from collections import Counter

    p = argparse.ArgumentParser(description=__doc__)
    for name in ["encoder", "linux", "probe", "cold", "work", "output"]:
        p.add_argument(name, type=lambda x: Path(x).resolve())
    p.add_argument("--jobs", type=int, default=3)
    a = p.parse_args()
    tools = Tools(a.encoder, a.linux, a.probe, a.cold)
    with ThreadPoolExecutor(a.jobs) as pool:
        results = Counter(pool.map(lambda case: check(tools, a.work, case), known()))
        print(results, flush=True)
        controls = dict(
            pool.map(
                lambda case: third(tools, a.work, case), itertools.product(WIDTHS, [False, True], [960, 992])
            )
        )
        duration = dict(
            pool.map(lambda case: lengths(tools, a.work, case), itertools.product(WIDTHS, [15, 31]))
        )
    save(a.output, {"matched": dict(results), "third": controls, "edits": duration})
