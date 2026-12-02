"""用显式带数的实测结果核对新增自动档的封装、绝对参数和各入口的实解 PCM。"""

import argparse
from concurrent.futures import ThreadPoolExecutor
from dataclasses import replace
from pathlib import Path
from tempfile import TemporaryDirectory
from types import SimpleNamespace

from bands import HERE, comparisons
from cases import sha
from matrix import Case, MODES, encode
from report import load, write_record
from verify import FILL, media, verify_one


def selected(measurements):
    for ceiling, case, scenes in comparisons():
        for count in (7, 12):
            explicit = replace(case, bands=count)
            key = f"{ceiling}/{explicit.key.removeprefix('noise15-')}"
            if measurements["gates"][key]["passes"]:
                assert ceiling == 160
                for scene in scenes:
                    c = replace(explicit, scene=scene)
                    yield c, measurements["tracks"][f"{ceiling}/{c.key}"]["hashes"]
                break

    previous = HERE.parent / "m7-2-acceptance-26df4ba"
    records = load(previous / "results.json")["tracks"]
    quality = load(previous / "quality.json")["tracks"]
    for mode in MODES:
        for scene in ("noise15", "shared", "event5", "event15"):
            c = Case(scene, mode, kbps=128, bands=7)
            row, ref = quality[c.key], quality[replace(c, bands=23).key]
            assert row["mean_db"] > ref["mean_db"] and row["minimum_db"] >= ref["minimum_db"]
            yield c, records[c.key]["hashes"]


def check(explicit, expected, args):
    case = replace(explicit, automatic=True)
    with TemporaryDirectory(dir=args.work) as wd:
        work = Path(wd)
        for platform, encoder in (("mac", args.encoder), ("linux", args.linux)):
            dest = work / platform / case.key
            dest.parent.mkdir()
            encode(case, encoder, args.inputs, work, dest)
        encode(explicit, args.encoder, args.inputs, work, work / "explicit")
        for ext, path in media(work / "explicit").items():
            data = path.read_bytes()
            assert sha(data) == expected[ext]
            assert all(media(work / platform / case.key)[ext].read_bytes() == data for platform in ("mac", "linux"))
        tmp = work / "verify"
        tmp.mkdir()
        row = verify_one(case, SimpleNamespace(**{**vars(args), "work": work}), tmp)
    return case.key, row


def main():
    p = argparse.ArgumentParser(description=__doc__)
    for name in ("work", "measurements", "inputs", "encoder", "linux", "seek", "forge", "cold", "pack"):
        p.add_argument(name, type=lambda s: Path(s).resolve())
    p.add_argument("--jobs", type=int, default=3)
    args = p.parse_args()
    FILL.FORGE = args.forge
    args.work.mkdir(parents=True, exist_ok=True)
    with ThreadPoolExecutor(args.jobs) as pool:
        rows = dict(pool.map(lambda pair: check(*pair, args), selected(load(args.measurements))))
    write_record(args.work / "automatic.json", rows)


if __name__ == "__main__":
    main()
