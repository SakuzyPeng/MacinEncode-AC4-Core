"""汇总逐流测量并执行跨写法的相等断言。保留全部质量读数和被拒绝的原配置。"""

import argparse
import gzip
import json
from dataclasses import replace
from pathlib import Path

from streams import matrix, supplements, save


def audio(row):
    return [
        row["forge_objects_sha256"],
        row["forge_mix_sha256"],
        *(row["drp"][m]["sha256"] for m in ("core", "objects")),
    ]


def report(work, out):
    base = matrix()
    extra = supplements()
    cases = {c: base.get(c, set()) | extra.get(c, set()) for c in base | extra}
    full = {}
    rows = {}
    for c, stages in cases.items():
        r = json.loads((work / "production" / (c.key + ".json")).read_text())
        assert not ({"failure", "cold_failure"} & r.keys()), (c.key, r)
        assert r.get("hashes") == json.loads((work / "linux" / c.key / "result.json").read_text()).get(
            "hashes"
        )
        if "gpac_codecs" in r:
            r["mp4box_info_codecs"] = r.pop("gpac_codecs")
        for m in r.get("drp", {}).values():
            if not m["nonzero"] and "mix_snr_db" in m:
                m["mix_snr_db"] = None
        full[c.key] = dict(stages=sorted(stages), **r)
        if "rejected" not in r:
            rows[c] = r
    equalities = {}
    for name, toggle in [
        ("coarse_core", "q"),
        ("two_point_core", "p"),
        ("zero_wet", "w2"),
        ("reduce_bands", "r"),
    ]:
        matches = []
        for c, r in rows.items():
            opts = c.options.split("+")
            if c.rate or toggle not in opts:
                continue
            if name == "zero_wet" and c.scene != "anchors":
                continue
            standard = replace(c, options="+".join(o for o in opts if o != toggle))
            if standard not in rows:
                continue
            control = rows[standard]
            assert (r["core_sha256"], r["oamd_sha256"], r["drp"]["core"]["sha256"]) == (
                control["core_sha256"],
                control["oamd_sha256"],
                control["drp"]["core"]["sha256"],
            ), (name, c.key)
            if name in ("zero_wet", "reduce_bands"):
                assert audio(r) == audio(control), (name, c.key)
            matches.append(c.key)
        assert matches, name
        equalities[name] = matches
    linked = [r for c, r in rows.items() if c.linked]
    assert all(r["cold_pcm_entries"] == len(r["entries"]) for r in linked)
    stage_results = {}
    for stage in range(1, 8):
        selected = [(c, full[c.key]) for c, stages in cases.items() if stage in stages]
        stage_results[stage] = dict(
            configurations=len(selected),
            positive=sum("hashes" in r for _, r in selected),
            frames=sum(r.get("frames", 0) for _, r in selected),
            rejected=[c.key for c, r in selected if "rejected" in r],
        )
    summary = dict(
        configurations=len(cases),
        positives=len(rows),
        frames=sum(r["frames"] for r in rows.values()),
        entries=sum(len(r["entries"]) for r in rows.values()),
        linked=len(linked),
        cold_pcm_entries=sum(r["cold_pcm_entries"] for r in linked),
        stages=stage_results,
        fixed_equalities=equalities,
        grouped_absolute=[c.key for c, r in rows.items() if r.get("grouped_absolute")],
    )
    save(out / "summary.json", summary)
    data = (
        json.dumps(full, sort_keys=True, ensure_ascii=False, allow_nan=False, separators=(",", ":")) + "\n"
    ).encode()
    with (
        (out / "production.json.gz").open("wb") as dst,
        gzip.GzipFile(filename="", mode="wb", mtime=0, fileobj=dst) as compressed,
    ):
        compressed.write(data)
    print(
        {
            k: summary[k]
            for k in ("configurations", "positives", "frames", "entries", "linked", "cold_pcm_entries")
        }
    )
    print({k: len(v) for k, v in equalities.items()})
    print("rejections", len(cases) - len(rows), "supplement", len(cases) - len(base))
    return summary


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("work", type=Path)
    p.add_argument("out", type=Path)
    a = p.parse_args()
    report(a.work, a.out)
