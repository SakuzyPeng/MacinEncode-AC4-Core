"""汇总完整矩阵，核对源端索引、PCM、历史结果和音质测量的交集。"""

import argparse
from collections import Counter
from itertools import product
import json
from pathlib import Path
import re
import subprocess

from matrix import Case, HERE, MODES, matrix
from cases import ROOT, sha
from verify import media


def load(path):
    return json.loads(path.read_text())


def write_record(path, value):
    # 每路频带测量在同一行，保留计算精度和 JSON 类型。
    text = json.dumps(value, ensure_ascii=False, indent=2, allow_nan=False)
    text = re.sub(r"\[\n[^\[\]{}]+\n *\]",
                  lambda m: json.dumps(json.loads(m[0]), ensure_ascii=False, allow_nan=False), text)
    path.write_text(text + "\n", encoding="utf-8")


def main():
    p = argparse.ArgumentParser(description=__doc__)
    for name in ("work", "mac_encoder", "linux_binary", "seek", "forge", "cold"):
        p.add_argument(name, type=lambda s: Path(s).resolve())
    args = p.parse_args()
    work = args.work
    cases = matrix()
    keys = {c.key for c in cases}
    selected = load(work / "selected.json")
    assert len(keys) == len(cases) and keys == {p.stem for p in (work / "rows").glob("*.json")} == set(selected)
    rows = {c.key: load(work / "rows" / (c.key + ".json")) for c in cases}
    quality = load(work / "quality.json")
    totals = Counter()
    for c in cases:
        r = rows[c.key]
        assert selected[c.key] == r["dry_sha256"], (c.key, "选定候选与独立读回的索引不同")
        for platform in ("mac", "linux"):
            assert {e: sha(f.read_bytes()) for e, f in media(work / platform / c.key).items()} == r["hashes"]
        group = "cbr" if c.kbps else "fixed"
        totals.update({group + "_streams": 1, group + "_frames": r["frames"], group + "_entries": len(r["entries"])})
        for key in ("time_rows", "sparse_objects", "absent_objects", "recovered_on_dependent", "core_omissions",
                    "upmix_omissions", "basic_reuse", "render_reuse", "core_differs_from_reencode"):
            totals[key] += r[key]
        if c.budget_boundary:
            assert r["oamd_template_kbps"] == 256 and r["explicit_128_rejection"].startswith("frame 2 ")
            totals["explicit_template_over_budget"] += 1
        if c.scene in ("aba", "ramp"):
            assert r["decoder_updates"]
        if c.kbps and c.scene not in ("aba", "ramp"):
            q = quality["tracks"][c.key]
            assert q["drp_core_sha256"] == r["pcm"]["drp.ac4_core"]
            assert q["forge_objects_sha256"] == r["pcm"]["forge_objects"]
            assert len(q["object_snr_db"]) == len(q["object_third_octave_db"]) == c.objects
            assert all(len(bands) == len(quality["centers_hz"]) for bands in q["object_third_octave_db"])
            totals["quality_cbr_streams"] += 1
    for mode, lfe in [("simple", False), ("aspx", True)]:
        base = rows[Case("transition", mode, lfe, bands=7, time=False, reuse=False).key]["pcm"]
        for s, a, t, r in product((False, True), repeat=4):
            test = rows[Case("transition", mode, lfe, 0, 7, 24, s, a, t, r).key]
            assert test["pcm"] == base and (not a or test["recovered_on_dependent"] > 0)
        totals["fixed_option_combinations"] += 16
    for scene, mode, lfe in product(("anchors", "short-noise"), MODES, (False, True)):
        base = rows[Case(scene, mode, lfe).key]["pcm"]
        for bands in (12, 7):
            assert rows[Case(scene, mode, lfe, bands=bands).key]["pcm"] == base
            totals["fixed_band_comparisons"] += 1
    old_quality = load(HERE.parent / "m7-1-b07e7f2/quality.json")["tracks"]
    for c in cases:
        if c.scene in ("panned", "panned-solo"):
            key = f"{c.scene}-{c.mode}{'-lfe' if c.lfe else ''}-0-b{c.bands}"
            assert quality["tracks"][c.key]["weak_steady_sha256"] == old_quality[key]["weak_steady_sha256"]
    for key in ("fixed_entries", "cbr_entries", "time_rows", "sparse_objects", "absent_objects",
                "recovered_on_dependent", "core_omissions", "upmix_omissions", "basic_reuse",
                "render_reuse", "core_differs_from_reencode"):
        assert totals[key] > 0
    assert quality["routes_matched"] == 12 and len(quality["gates"]) == 24
    assert totals["explicit_template_over_budget"] == 4
    assert rows[Case("noise15", kbps=128).key]["different_core_negative"]
    assert rows[Case("aba", kbps=128, interval=6).key]["late_update_negative"]
    assert rows[Case("ramp", kbps=128).key]["unfinished_ramp_negative"]
    previous = HERE.parent / "m7-2-fixes-558bc3d"
    assert (work / "bytes.csv").read_bytes() == (previous / "bytes.csv").read_bytes()
    assert load(work / "startup.json") == load(previous / "startup.json")
    baseline = load(work / "baseline.json")
    assert baseline["m3_to_m6"] == load(HERE.parent / "m7-1-b07e7f2/regression.json")
    assert [baseline[k]["matched_file_hashes"] for k in ("explicit", "automatic")] == [538, 162]
    controls = load(work / "controls.json")
    assert len(controls["streams"]) == 10 and controls["false_entry"]["frame"] == 8
    totals["controlled_streams"] = len(controls["streams"])
    totals["controlled_frames"] = sum(v["frames"] for v in controls["streams"].values())
    totals["controlled_entries"] = sum(len(v["entries"]) for v in controls["streams"].values())
    totals["distinct_production_ac41"] = len({v["hashes"][".ac4"] for v in rows.values()})
    tools = {name: sha(getattr(args, name).read_bytes()) for name in ("mac_encoder", "linux_binary", "seek", "forge", "cold")}
    commit = subprocess.check_output(["git", "rev-parse", "26df4ba^{commit}"], cwd=ROOT, text=True).strip()
    out = work / "report"
    out.mkdir(exist_ok=True)
    write_record(out / "results.json", dict(encoder_commit=commit, tool_sha256=tools, totals=dict(totals), tracks=rows))
    for name, value in (("quality", quality), ("controls", controls), ("baseline", baseline)):
        write_record(out / f"{name}.json", value)
    print(json.dumps(totals, indent=2))


if __name__ == "__main__":
    main()
