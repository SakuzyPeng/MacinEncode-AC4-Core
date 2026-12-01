"""按相同输入与帧预算生成公开编码器和 ADR-0011 余量细化探针的码流。"""

import argparse
from concurrent.futures import ThreadPoolExecutor
import json
import os
from pathlib import Path
import subprocess
import sys

HERE = Path(__file__).resolve().parent
M7 = HERE.parent / "m7-1-b07e7f2"
sys.path.insert(0, str(M7))
from cases import Case, MODES, load_module, sha


def matrix():
    return [
        Case(scene, mode, False, rate, 23)
        for scene in ("shared", "noise15", "noise5")
        for mode in (("simple",) if scene == "noise5" else MODES)
        for rate in ((128, 256, 768, 1500) if scene == "noise5" else (128, 256, 768))
    ]


def check_inputs(inputs):
    registered = json.loads((M7 / "input-hashes.json").read_text())
    for scene in {c.scene for c in matrix()}:
        path = inputs / scene / "scene.txt"
        names = ["scene.txt", *(line.split()[1] for line in path.read_text().splitlines() if line.startswith("object "))]
        for name in names:
            assert sha((path.parent / name).read_bytes()) == registered[f"{scene}/{name}"], (scene, name)


def encode(inputs, official, work, jobs):
    check_inputs(inputs)
    work.mkdir(parents=True, exist_ok=True)
    build = load_module("m6_allocation", HERE.parent / "m6-cbr-followup-44a1569/measure.py")
    split = build.build_encoders(work / "bin") / "m6_split"
    registered = json.loads((M7 / "structure.json").read_text())["tracks"]

    def pair(c):
        for policy, program in (("uniform", official), ("refined", split)):
            out = work / c.key / policy
            out.mkdir(parents=True)
            run = subprocess.run(
                [program, MODES[c.mode], "--cbr", str(c.rate), inputs / c.scene / "scene.txt", out, "160"],
                env=dict(os.environ, M6_PROBE_PRIORITY="fill"), capture_output=True, text=True,
            )
            if run.returncode:
                raise RuntimeError(f"{c.key} {policy}: {run.stderr}")
            if policy == "uniform":
                for ext, expected in registered[c.key]["hashes"].items():
                    assert sha((out / ("scene" + ext)).read_bytes()) == expected, (c.key, ext)

    with ThreadPoolExecutor(jobs) as pool:
        list(pool.map(pair, matrix()))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("inputs", type=Path)
    parser.add_argument("encoder", type=Path)
    parser.add_argument("work", type=Path, help="新的实验目录")
    parser.add_argument("--jobs", type=int, default=3)
    args = parser.parse_args()
    encode(args.inputs.resolve(), args.encoder.resolve(), args.work.resolve(), args.jobs)
