"""按每组配置所需的最新选项，使用当时的正式例程重编两种封装，对照当前基线。"""

import argparse
from concurrent.futures import ThreadPoolExecutor
import json
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory

from streams import ROOT, matrix, supplements, save, sha

REVS = ["76b6cd9", "9b355d9", "e3f167f", "7ce2fc1", "63244c1", "e664da7", "2af9260", "fca8756"]


def stage(c):
    n = 6 if c.objects > 15 or c.level else 0
    for t in c.options.split("+") if c.options else ():
        n = max(n, {"q": 1, "p": 2, "w": 3, "r": 4, "s": 5, "f": 7}[t[0]])
    return n


def build(rev, work, target):
    exe = work / f"encoder-{rev}"
    if exe.is_file():
        return exe
    with TemporaryDirectory(dir=work) as td:
        d = Path(td)
        archive = subprocess.check_output(["git", "archive", rev, "crates/macinencode-ac4-core"], cwd=ROOT)
        subprocess.run(["tar", "-xf", "-", "-C", d], input=archive, check=True)
        crate = d / "crates/macinencode-ac4-core"
        lib = d / "libmacinencode_ac4_core.rlib"
        options = [
            "rustc",
            "--edition",
            "2024",
            "-O",
            "-Awarnings",
            "--cfg",
            'feature="ajoc-tables"',
            "--cfg",
            'feature="spec-tables"',
            "-L",
            f"dependency={target}/release/deps",
            "--extern",
            f"libm={target}/release/liblibm.rlib",
        ]
        subprocess.run(
            [
                *options,
                "--crate-type",
                "rlib",
                "--crate-name",
                "macinencode_ac4_core",
                crate / "src/lib.rs",
                "-o",
                lib,
            ],
            check=True,
        )
        subprocess.run(
            [*options, "--extern", f"macinencode_ac4_core={lib}", crate / "examples/m3_encode.rs", "-o", exe],
            check=True,
        )
    return exe


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("work", type=lambda x: Path(x).resolve())
    p.add_argument("target", type=lambda x: Path(x).resolve())
    p.add_argument("--jobs", type=int, default=3)
    a = p.parse_args()
    bins = a.work / "previous"
    bins.mkdir(exist_ok=True)
    cases = matrix() | supplements()
    result = {}
    for j, rev in enumerate(REVS):
        selected = [c for c in cases if stage(c) == j]
        exe = build(rev, bins, a.target)

        def run(c):
            src = a.work / "inputs" / c.scene / ("with-low.txt" if c.lfe else "scene.txt")
            with TemporaryDirectory(dir=a.work) as td:
                d = Path(td)
                r = subprocess.run([exe, *c.flags(), src, d, "160"], capture_output=True, text=True)
                row = json.loads((a.work / "mac" / c.key / "result.json").read_text())
                if "rejected" in row:
                    assert r.returncode and not list(d.iterdir()) and r.stderr.strip() == row["rejected"], (
                        rev,
                        c.key,
                        r.stderr,
                    )
                else:
                    assert (
                        not r.returncode
                        and {f.suffix: sha(f.read_bytes()) for f in d.iterdir()} == row["hashes"]
                    ), (rev, c.key, r.stderr)
                return int("rejected" not in row)

        with ThreadPoolExecutor(a.jobs) as pool:
            success = sum(pool.map(run, selected))
        result[rev] = dict(
            configurations=len(selected), hash_pairs=success, rejections=len(selected) - success
        )
        save(a.work / "previous.json", result)
        print(rev, result[rev], flush=True)


if __name__ == "__main__":
    main()
