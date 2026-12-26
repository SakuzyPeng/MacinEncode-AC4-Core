"""验证 M9 封存的矩阵结果，按请求和按手动重放的候选分别统计。"""

import argparse
import csv
import gzip
import itertools
import json
from collections import Counter
from pathlib import Path

from audit import save, sha
from batch import serialize
from programs import COUNTS, MODES, RATES, SWITCHES, WIDTHS, budget, profiles
from selection import compare, stats


def outcome(programs, manifest):
    archive = json.loads(gzip.decompress(programs.read_bytes()))
    proof = json.loads(manifest.read_text())
    version = archive["environment"]
    assert version["split"] == "acceptance"
    for key, digest in version["tools"].items():
        if key in ("mac-bin", "linux-bin", "probe", "cold"):
            ref = proof["tools"][{"mac-bin": "encoder", "linux-bin": "linux_bin"}.get(key, key)]
        else:
            ref = proof["sha256"]["docs/verification/m9/" + key]
        assert ref == digest, (key, ref, digest)
    groups = archive["rows"]
    assert set(groups) == {f"{n}/{r}" for n, r in itertools.product(COUNTS, RATES)}
    all_trials = []
    requests = []
    for n, r in itertools.product(COUNTS, RATES):
        group = groups[f"{n}/{r}"]
        trials = group["trials"]
        assert len(trials) == 36 and len(group["cases"]) == 12
        for w in WIDTHS:
            for key, flag in profiles(w, r).items():
                trial = trials[key]
                assert trial["flags"] == flag
                if "rejected" in trial:
                    assert trial["frame"] == budget(trial["rejected"], r)
                else:
                    assert len(trial["measured"]) == len(trial["predicted"]) == n
                    assert all(trial[k] == v for k, v in stats(trial["measured"]).items())
                    assert not trial["lost"] and trial["entries"] == list(range(18))
                    assert trial["max_error_db"] < proof["matrix"]["estimate_error_limit_db"]
                    caps = proof["limits"][f"{w}-simple"]
                    assert all(
                        x <= caps[k]
                        for k, x in zip(
                            ["direction", "leak", "level_db", "step"], trial["routing"][2:], strict=True
                        )
                    )
                all_trials.append(trial)
        for tuning, mode in itertools.product(SWITCHES, MODES):
            t = int(tuning)
            request = group["cases"][f"{mode}/{t}"]
            key = request["selected"]
            ref = request["reference"]
            pool = request["candidates"]
            assert all(i in trials for i in pool) and len(pool) == len(set(pool))
            row = {
                "objects": n,
                "kbps": r,
                "mode": mode,
                "tuning": t,
                "trials": len(pool),
                "result": "encoded" if key else "budget",
                "choice": key,
                "reference": ref,
            }
            if key is None:
                assert all("rejected" in trials[i] for i in pool)
                row["failure_frames"] = ",".join(str(k) for k in sorted({trials[i]["frame"] for i in pool}))
            else:
                selected = trials[key]
                assert key in pool and selected["hashes"] == request["hashes"]
                if mode.isdigit():
                    assert selected["flags"].startswith(f"--core-channels {mode} ")
                complete = group["cases"][f"quality/{t}"]["candidates"] if mode == "balanced" else pool
                assert compare(trials, key, ref, complete) == request["comparison"]
                for field in ("minimum", "mean", "worst", "max_error_db"):
                    row[field] = selected[field]
                for field, value in request["comparison"].items():
                    if field != "changes_db":
                        row[field] = value
                best = trials[row["measured_best"]]
                row.update(best_minimum=best["minimum"], best_mean=best["mean"], flags=selected["flags"])
                if ref:
                    row.update(reference_minimum=trials[ref]["minimum"], reference_mean=trials[ref]["mean"])
            requests.append(row)
    assert len(all_trials) == 720 and len(requests) == 240
    return requests, all_trials


def describe(rows):
    complete = [r for r in rows if r["choice"]]
    compared = [r for r in complete if r["reference"]]
    improved = [r for r in compared if r["mean_change_db"] > 0]
    return {
        "total": len(rows),
        "success": len(complete),
        "budget": len(rows) - len(complete),
        "widths": dict(sorted(Counter(r["choice"].split(".")[0] for r in complete).items())),
        "compared": len(compared),
        "higher_mean": len(improved),
        "same_mean": sum(r["mean_change_db"] == 0 for r in compared),
        "min_change_db": min((r["minimum_change_db"] for r in compared), default=None),
        "mean_change_db": sum(r["mean_change_db"] for r in compared) / len(compared) if compared else None,
        "measured_best": sum(r["rank"] == 1 for r in complete),
        "largest_gap_db": max((r["mean_gap_db"] for r in complete), default=None),
    }


def summarize(requests, trials):
    positive = [r for r in trials if "measured" in r]
    out = {
        "requests": describe(requests),
        "manual": describe([r for r in requests if r["mode"].isnumeric()]),
        "automatic": describe([r for r in requests if not r["mode"].isnumeric()]),
        "profiles": {
            f"{mode}/{int(t)}": describe([r for r in requests if r["mode"] == mode and r["tuning"] == t])
            for mode, t in itertools.product(MODES, SWITCHES)
        },
        "kbps": {r: describe([v for v in requests if v["kbps"] == r]) for r in RATES},
        "trials": {
            "total": len(trials),
            "success": len(positive),
            "budget": len(trials) - len(positive),
            "frames": sum(r["frames"] for r in positive),
            "entries": sum(len(r["entries"]) for r in positive),
            "sparse_reference_frames": sum(r.get("sparse_reference_frames", 0) for r in positive),
            "objects": sum(len(r["measured"]) for r in positive),
            "stronger_other": sum(len(r["stronger_other"]) for r in positive),
            "lost": sum(len(r["lost"]) for r in positive),
            "max_error_db": max(r["max_error_db"] for r in positive),
            "minimum_measured_snr_db": min(r["minimum"] for r in positive),
            "routed": sum(r["routing"][0] > 0 for r in positive),
            "peaks": [max(r["routing"][i] for r in positive) for i in range(2, 6)],
        },
    }
    return out


def main():
    p = argparse.ArgumentParser(description=__doc__)
    for field in ("programs", "manifest", "summary", "csv"):
        p.add_argument(field, type=Path)
    a = p.parse_args()
    rows, trials = outcome(a.programs, a.manifest)
    result = summarize(rows, trials)
    keys = list(dict.fromkeys(key for row in rows for key in row))
    with a.csv.open("w", newline="") as dst:
        writer = csv.DictWriter(dst, fieldnames=keys, lineterminator="\n")
        writer.writeheader()
        writer.writerows(rows)
    result["digest"] = sha(serialize(rows).encode())
    save(a.summary, result)
    print(serialize(result["requests"]))
    print(serialize(result["trials"]))


if __name__ == "__main__":
    main()
