"""M3–M7 的关功能回归。自动带数使用 M7 最终主线；早期验收表的变更另计数。"""

import argparse
from concurrent.futures import ThreadPoolExecutor
import json
import subprocess
from pathlib import Path
import sys
from tempfile import TemporaryDirectory

from streams import ROOT, save, sha

sys.path.insert(0, str(ROOT / "docs/verification/m7-2-acceptance-26df4ba"))
import matrix
import baseline
import cases


def main():
    p = argparse.ArgumentParser(description=__doc__)
    for name in ("work", "inputs", "encoder", "before", "target", "m6", "static", "forge"):
        p.add_argument(name, type=lambda x: Path(x).resolve())
    p.add_argument("--jobs", type=int, default=4)
    a = p.parse_args()
    vb = matrix.HERE
    previous = baseline.load_module("m71reg", baseline.auto.EXPLICIT / "regression.py")
    with TemporaryDirectory(dir=a.work) as wd:
        # 旧驱动只补上 M8 新增的两个缺省配置项，输入和独立比较保持不变。
        temp = Path(wd)
        src = (ROOT / "docs/verification/m6-acceptance-863bd0f/record.rs").read_text()
        marker = "parameters: AjocParameterCoding::DENSE,"
        assert src.count(marker) == 1
        src = src.replace(
            marker, marker + "\n        allocation: Default::default(), md_compat: Default::default(),"
        )
        source = temp / "record.rs"
        source.write_text(src.replace("../../../crates/", str(ROOT / "crates") + "/"))
        driver = temp / "record"
        subprocess.run(
            [
                "rustc",
                "--edition",
                "2024",
                "-O",
                source,
                "--extern",
                f"macinencode_ac4_core={a.target}/release/libmacinencode_ac4_core.rlib",
                "-L",
                f"dependency={a.target}/release/deps",
                "-o",
                driver,
            ],
            check=True,
        )
        legacy = previous.verify(a.encoder, driver, a.m6, a.static, a.forge, Path(wd))
    assert legacy == json.loads((baseline.auto.EXPLICIT / "regression.json").read_text())
    result = {"legacy": legacy}
    m7work = a.work / "previous-scenes"
    m7work.mkdir(exist_ok=True)
    if not (m7work / "scenes").exists():
        matrix.prepare(a.inputs, m7work)
    for group, trials, old in [
        (
            "explicit",
            cases.cases(),
            json.loads((baseline.auto.EXPLICIT / "structure.json").read_text())["tracks"],
        ),
        (
            "auto",
            baseline.auto.matrix(),
            json.loads((baseline.auto.HERE / "results.json").read_text())["streams"],
        ),
        ("linked", matrix.matrix(), json.loads((vb / "results.json").read_text())["tracks"]),
    ]:

        def run(c):
            def encoded(exe):
                with TemporaryDirectory(dir=a.work) as wd:
                    folder = Path(wd)
                    if group == "explicit":
                        cases.encode_case(c, exe, a.inputs, folder)
                        folder /= c.key
                    elif group == "auto":
                        baseline.auto.encode_one(exe, a.inputs, folder, c, "auto")
                    else:
                        folder = folder / "out"
                        matrix.encode(c, exe, a.inputs, m7work, folder)
                    return {
                        f.suffix: sha(f.read_bytes())
                        for f in folder.iterdir()
                        if f.suffix in (".ac4", ".mp4")
                    }

            actual = encoded(a.encoder)
            assert len(actual) == 2
            historical = old[c.key]["hashes"]
            if group == "auto" or (group == "linked" and c.automatic):
                assert actual == encoded(a.before), (group, c.key)
            else:
                assert actual == historical, (group, c.key)
            return c.key, actual if actual != historical else None

        with ThreadPoolExecutor(a.jobs) as pool:
            r = dict(pool.map(run, trials))
        result[group] = dict(
            streams=len(r), matched_hash_pairs=len(r), final_m7_changes={k: v for k, v in r.items() if v}
        )
        print(group, len(r), flush=True)
    save(a.work / "regression.json", result)


if __name__ == "__main__":
    main()
