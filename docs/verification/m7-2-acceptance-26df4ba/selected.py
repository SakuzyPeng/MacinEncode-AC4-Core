"""核对正式码流与选定候选的量化索引。临时编译的 Rust 库只额外记录各帧的 dry。"""

import argparse
from concurrent.futures import ThreadPoolExecutor
import json
import os
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory

from matrix import HERE, encode, matrix
from cases import ROOT, save, sha


def build(scratch, revision, target):
    archive = subprocess.check_output(["git", "archive", revision, "crates/macinencode-ac4-core"], cwd=ROOT)
    subprocess.run(["tar", "-xf", "-"], cwd=scratch, input=archive, check=True)
    # 临时目录可以位于本仓库的 artifacts 内，显式限制 git 的仓库发现范围。
    env = dict(os.environ, GIT_CEILING_DIRECTORIES=str(scratch.parent))
    subprocess.run(["git", "apply", HERE / "selected.patch"], cwd=scratch, env=env, check=True)
    crate = scratch / "crates/macinencode-ac4-core"
    lib = scratch / "libmacinencode_ac4_core.rlib"
    deps = ["-L", f"dependency={target / 'release/deps'}"]
    rust = ["rustc", "--edition", "2024", "-O", *deps]
    env.setdefault("MACINENCODE_SPEC_TABLES", str(target / "spec-tables"))
    subprocess.run([*rust, "--crate-name", "macinencode_ac4_core", "--crate-type", "rlib",
                    "--cfg", 'feature="spec-tables"', "--cfg", 'feature="ajoc-tables"',
                    "--extern", f"libm={target / 'release/liblibm.rlib'}", crate / "src/lib.rs", "-o", lib],
                   check=True, env=env)
    encoder = scratch / "selected-encoder"
    subprocess.run([*rust, "--extern", f"macinencode_ac4_core={lib}", crate / "examples/m3_encode.rs",
                    "-o", encoder], check=True)
    return encoder


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("work", type=lambda s: Path(s).resolve())
    p.add_argument("inputs", type=lambda s: Path(s).resolve())
    p.add_argument("--revision", default="26df4ba")
    p.add_argument("--jobs", type=int, default=3)
    args = p.parse_args()
    meta = subprocess.check_output(["cargo", "metadata", "--locked", "--no-deps", "--format-version", "1"], cwd=ROOT)
    target = Path(json.loads(meta)["target_directory"])
    subprocess.run(["cargo", "build", "--locked", "--release", "-p", "libm"], cwd=ROOT, check=True)
    with TemporaryDirectory(dir=args.work) as td:
        encoder = build(Path(td), args.revision, target)

        def one(c):
            with TemporaryDirectory(dir=td) as wd:
                folder = Path(wd)
                dump = folder / "dry"
                out = folder / "out"
                encode(c, encoder, args.inputs, args.work, out, dict(os.environ, M7_SELECTED_DRY=str(dump)))
                for ext in ("*.ac4", "*.mp4"):
                    file, = out.glob(ext)
                    assert file.read_bytes() == (args.work / "mac" / c.key / file.name).read_bytes(), c.key
                values = dump.read_bytes()
                n = (3392 + c.samples + 2047) // 2048
                assert len(values) == n * c.objects * 5 * c.bands
                return c.key, sha(values)

        with ThreadPoolExecutor(args.jobs) as jobs:
            save(args.work / "selected.json", dict(jobs.map(one, matrix())))


if __name__ == "__main__":
    main()
