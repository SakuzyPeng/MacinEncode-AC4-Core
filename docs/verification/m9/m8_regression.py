"""从历史场景重新编码 M8 的 317 项，逐字节比较两平台，并与 ee91e76 的输出哈希或错误核对。"""

import argparse
import gzip
import json
from pathlib import Path
from tempfile import TemporaryDirectory

from audit import HISTORY, save, sha
from batch import batch, fingerprint, serialize
from measure import Tools, encode_both
from streams import matrix, supplements


def main():
    p = argparse.ArgumentParser(description=__doc__)
    for name in ("encoder", "linux", "linux_bin", "inputs", "work", "output"):
        p.add_argument(name, type=lambda x: Path(x).resolve())
    p.add_argument("--jobs", type=int, default=4)
    p.add_argument("--sample", action="store_true")
    a = p.parse_args()
    history = HISTORY / "m8-acceptance-ee91e76"
    original = history / "production.json.gz"
    manifest = history / "manifest.json"
    sources = json.loads(manifest.read_text())["inputs_sha256"]
    for key, expected in sources.items():
        assert sha((a.inputs / key).read_bytes()) == expected, key
    bench = json.loads(gzip.decompress(original.read_bytes()))
    cases = matrix() | supplements()
    assert {c.key for c in cases} == bench.keys() and len(cases) == 317
    subset = [
        c
        for c in cases
        if not a.sample
        or (c.scene == "anchors" and c.mode == "simple" and not c.options)
        or c.key == "jump15-simple-0-b23-base-n1-m0"
        or (c.scene == "slice15" and c.options == "p+r")
    ]
    tools = Tools(a.encoder, a.linux, None, None)

    def run(c):
        scene = a.inputs / c.scene / ("with-low.txt" if c.lfe else "scene.txt")
        with TemporaryDirectory(dir=a.work) as tmp:
            log, files = encode_both(tools, scene, Path(tmp), c.flags())
            if files:
                row = {"hashes": {ext: sha(path.read_bytes()) for ext, path in files.items()}}
            else:
                row = {"rejected": log}
            field = next(iter(row))
            assert row[field] == bench[c.key].get(field), (c.key, row, bench[c.key].get(field))
            return row

    metadata = {
        "baseline": "ee91e76",
        "inputs": len(sources),
        "tools": fingerprint(
            ["m8_regression"], [a.encoder, a.linux_bin, original, manifest, history / "streams.py"]
        ),
    }
    rows = batch(a.jobs, a.output.with_suffix(".gz"), metadata, [(c.key, c) for c in subset], run)
    passed = sum("hashes" in v for v in rows.values())
    if not a.sample:
        assert (len(rows), passed) == (317, 292)
    result = {
        **metadata,
        "cases": len(rows),
        "identical_both_files": passed,
        "identical_errors": len(rows) - passed,
        "result_sha256": sha(serialize(rows).encode()),
    }
    save(a.output, result)
    print("matched", passed, "unchanged refusals", len(rows) - passed)


if __name__ == "__main__":
    main()
