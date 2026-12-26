"""从实解记录逐项核对 Rust 的播放判定。用新编码器重新生成两个封装，核对每路标记和本体 SNR。"""

import argparse
import gzip
import json
import subprocess
from collections import Counter
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from tempfile import TemporaryDirectory

import numpy as np
from audit import inspect, pcm, sha
from batch import serialize
from extensions import snr
from materials import materialize
from playback import FORMATS, SAMPLES, cases, inputs, key

HERE = Path(__file__).resolve().parent


def statuses(rlib, work):
    """仅链接发布库。临时驱动未包含任何静音或可播判定。"""
    with TemporaryDirectory(dir=work) as folder:
        exe = Path(folder) / "status"
        subprocess.run(
            [
                "rustc",
                "--edition=2024",
                HERE / "targets.rs",
                "--extern",
                f"macinencode_ac4_core={rlib}",
                "-L",
                f"dependency={rlib.parent / 'deps'}",
                "-o",
                exe,
            ],
            check=True,
        )
        data = subprocess.check_output([exe], text=True)
    records = {}
    for line in data.splitlines():
        name, *states = line.split("\t")
        assert name not in records and len(states) == 5
        records[name] = states
    assert len(records) == 4 * 22 * 8 * 4
    return records


def validate_table(checks, rows, subset=False):
    registered = {key(s) for s in cases()}
    assert len(registered) == 1024
    if not subset:
        assert registered == rows.keys()
    assert rows.keys() <= registered
    for name, actual in checks.items():
        if name in rows:
            entry = rows[name]
            assert not entry["objects_wrong"]
            assert entry["drp"][:3] == entry["drp"][3:]
            assert actual == entry["drp"][:3] + ["audible", "audible"], (name, actual, entry)
        elif name not in registered:
            assert actual == ["unverified"] * 5, (name, actual)
    assert registered <= checks.keys()


def verify(a, s, reference):
    voices, _, low = inputs(s.width, s.objects)
    with TemporaryDirectory(dir=a.work) as folder:
        tmp = Path(folder)
        path = materialize(tmp / "scene", voices, low if s.lfe else None)
        opts = [
            "--core-channels",
            str(s.width),
            "--playback",
            "iclforge-objects",
            "--md-compat",
            str(s.level),
        ]
        if s.mode == "aspx":
            opts += ["--aspx"]
        result = subprocess.run([a.encoder, *opts, path, tmp], capture_output=True, text=True, check=True)
        if s.level in (4, 7):
            assert "4.3.0.19350" in result.stderr and "silence" in result.stderr
        assert [sha((tmp / ("scene" + ext)).read_bytes()) for ext in FORMATS] == reference["hashes"], key(s)
        target = tmp / "decoded"
        raw, entries, _ = inspect(a.probe, tmp / "scene.ac4", s, target)
        assert entries == list(range(len(raw)))
        for name, channels in [("core", s.width), ("objects", s.objects)]:
            samples = pcm(target, channels + int(s.lfe), len(raw), name)[int(s.lfe) :]
            assert sha(samples.tobytes()) == reference[name + "_pcm"]
        original = np.asarray([v.signal for v in voices], dtype="<f4").astype(float)
        score = [
            snr(x, y) for x, y in zip(original, samples[:, 3361 : 3361 + SAMPLES].astype(float), strict=True)
        ]
        assert np.isfinite(score).all() and samples.any()
        return key(s), score


def main():
    p = argparse.ArgumentParser(description=__doc__)
    for name in ["encoder", "rlib", "probe", "work", "evidence", "output"]:
        p.add_argument(name, type=lambda x: Path(x).resolve())
    p.add_argument("--sample", action="store_true")
    p.add_argument("--jobs", type=int, default=4)
    a = p.parse_args()
    evidence = json.loads(gzip.decompress(a.evidence.read_bytes()))
    env = evidence["environment"]
    assert env["version"] == "Dolby Reference Player 4.3.0.19350"
    assert env["script"] == sha((HERE / "playback.py").read_bytes()) and env["probe"] == sha(
        a.probe.read_bytes()
    )
    rows = evidence["rows"]
    checks = statuses(a.rlib, a.work)
    validate_table(checks, rows, a.sample)
    print(
        "status checks",
        len(checks) * 5,
        "output states",
        Counter(flag for r in rows.values() for flag in r["drp"]),
        flush=True,
    )
    tasks = [s for s in cases() if key(s) in rows]
    with ThreadPoolExecutor(a.jobs) as pool:
        scores = dict(pool.map(lambda s: verify(a, s, rows[key(s)]), tasks))
    assert scores.keys() == rows.keys()
    out = {
        "encoder": sha(a.encoder.read_bytes()),
        "evidence": sha(a.evidence.read_bytes()),
        "lookup": sha(serialize(checks).encode()),
        "profile_count": len(checks),
        "matched": len(scores),
        "snr_db": scores,
    }
    a.output.write_bytes(gzip.compress(serialize(out).encode(), mtime=0))
    print(
        "reproduced",
        len(scores),
        "programs",
        sum(map(len, scores.values())),
        "objects",
        min(min(r) for r in scores.values()),
        "dB",
    )


if __name__ == "__main__":
    main()
