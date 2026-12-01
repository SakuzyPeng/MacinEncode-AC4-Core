"""用本次 release 编码器复跑缺省、显式和自动带数的历史登记。每次只保留一条流。"""

import argparse
from concurrent.futures import ThreadPoolExecutor
import json
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory

from matrix import HERE
import cases
from cases import load_module, save, sha

sys.path.insert(0, str(HERE.parent / "m7-auto-760baa8"))
import acceptance as auto


def main():
    p = argparse.ArgumentParser(description=__doc__)
    for name in ("work", "inputs", "encoder", "record", "m6", "static", "forge"):
        p.add_argument(name, type=lambda s: Path(s).resolve())
    p.add_argument("--jobs", type=int, default=3)
    args = p.parse_args()
    auto.check_inputs(args.inputs)
    result = {}
    previous = load_module("m71_regression", auto.EXPLICIT / "regression.py")
    with TemporaryDirectory(dir=args.work) as wd:
        legacy = previous.verify(args.encoder, args.record, args.m6, args.static, args.forge, Path(wd))
    assert legacy == json.loads((auto.EXPLICIT / "regression.json").read_text())
    result["m3_to_m6"] = legacy
    for automatic in (False, True):
        label = "automatic" if automatic else "explicit"
        matrix = auto.matrix() if automatic else cases.cases()
        file = auto.HERE / "results.json" if automatic else auto.EXPLICIT / "structure.json"
        registered = json.loads(file.read_text())
        tracks = registered["streams" if automatic else "tracks"]
        assert {c.key for c in matrix} == set(tracks)

        def check(c):
            with TemporaryDirectory(dir=args.work) as wd:
                folder = Path(wd)
                if automatic:
                    _, log = auto.encode_one(args.encoder, args.inputs, folder, c, "auto")
                    assert ("automatic, no accepted tier" if c.bands == 23 else "automatic, accepted tier") in log
                else:
                    cases.encode_case(c, args.encoder, args.inputs, folder)
                    folder = folder / c.key
                hashes = {f.suffix: sha(f.read_bytes()) for f in folder.iterdir() if f.suffix in (".ac4", ".mp4")}
                assert hashes == tracks[c.key]["hashes"], c.key

        with ThreadPoolExecutor(args.jobs) as jobs:
            list(jobs.map(check, matrix))
        with TemporaryDirectory(dir=args.work) as wd:
            tmp = Path(wd)
            if automatic:
                errors = auto.rejections(args.encoder, args.inputs, tmp)
            else:
                errors = {}
                for key in registered["rejections"]:
                    scene, mode, rate = key.split("-")
                    flags = ["--cbr", rate] if int(rate) else []
                    run = subprocess.run([args.encoder, cases.MODES[mode], *flags, "--bands", "23",
                                          args.inputs / scene / "scene.txt", tmp, "160"], capture_output=True, text=True)
                    assert run.returncode == 1 and not list(tmp.iterdir())
                    errors[key] = run.stderr.strip()
        assert errors == registered["rejections"]
        result[label] = dict(streams=len(tracks), matched_file_hashes=2 * len(tracks), rejections=errors)
    save(args.work / "baseline.json", result)


if __name__ == "__main__":
    main()
