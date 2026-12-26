"""M9-15 的 240 组主请求及其去重候选。每个请求完整执行，不用候选重放替代选路。"""

import argparse
import itertools
import json
import shlex
from pathlib import Path
from tempfile import TemporaryDirectory

from audit import sha
from batch import batch, fingerprint
from estimates import quality
from materials import COUNTS, LENGTH, materialize, scenes
from measure import Tools, encode_both
from selection import BUDGET, HERE, WIDTHS, compare, details, file_hashes, parse

RATES = (128, 192, 256, 768, 1500)
MODES = (*map(str, WIDTHS), "balanced", "quality")
SWITCHES = (False, True)


def profiles(width, rate):
    """独立展开 ADR-0023 的候选表。参数顺序同时是例程答复中可直接重放的顺序。"""
    table = {}
    for j, bands in enumerate([23, 23, 7, 12, 7, 7, 23, 12, 7]):
        opts = f"--core-channels {width} --cbr {rate} --bands {bands}"
        if j == 7:
            opts += " --smoothing 3"
        if j == 8:
            opts += " --decorrelators 1"
        opts += " --adaptive-downmix"
        if j:
            opts += " --sparse --absent"
            if j == 4:
                opts += " --coarse"
            if j in (5, 6):
                opts += " --two-points"
            if j != 8:
                opts += " --reduce-bands"
            opts += " --refine-with-fill"
        table[f"{width}.{j}"] = opts
    return table


def budget(message, rate):
    match = BUDGET.fullmatch(message)
    assert match, message
    at, required, limit = map(int, match.groups())
    assert 0 <= at < 18 and required > limit
    assert limit == 2 * (at + 1) * rate * 1000 // 375 - 2 * at * rate * 1000 // 375
    return at


def request(tools, work, path, mode, rate, tuning, records, lookup):
    options = ["--core-channels", mode, "--adaptive-downmix", "--cbr", str(rate), "--estimate-quality"]
    if tuning:
        options += ["--auto-tune"]
    report = tuning or not mode.isnumeric()
    if report:
        options += ["--report-candidates"]
    with TemporaryDirectory(dir=work) as td:
        log, files = encode_both(tools, path, Path(td), options)
        trials, selected, ref, ranks = parse(log)
        if not report:
            trial = {"flags": profiles(int(mode), rate)[mode + ".0"]}
            if files:
                selected = 0
            else:
                trial.update(rejected=log, frame=budget(log, rate))
            trials = [trial]
        assert trials and bool(files) == (selected is not None)
        ids = []
        for t in trials:
            key = lookup[t["flags"]]
            if "rejected" in t:
                assert t["frame"] == budget(t["rejected"], rate)
            elif report:
                assert t["bytes"] == 2 * 18 * rate * 1000 // 375
            if key in records:
                first = records[key]
                assert all(first[k] == t[k] for k in first.keys() & t.keys()), (key, first, t)
                assert ("rejected" in first) == ("rejected" in t)
                first.update(t)
            else:
                records[key] = t
            ids.append(key)
        widths = {key.split(".")[0] for key in ids}
        if mode.isnumeric():
            assert widths == {mode}
        elif mode == "quality":
            assert widths == set(map(str, WIDTHS))
        else:
            assert "5" in widths
        for width in widths:
            assert [i for i in ids if i.startswith(width + ".")] == [
                f"{width}.{j}" for j in range(9 if tuning else 1)
            ]
        row = {"candidates": ids, "selected": None, "reference": None, "ranking": ranks}
        if files:
            assert bool(ranks) == (not mode.isnumeric())
            if ranks:
                assert {r[0] for r in ranks} == set(WIDTHS)
            row.update(
                hashes=file_hashes(files),
                selected=ids[selected],
                estimate=quality(log, LENGTH),
                reference=ids[ref] if ref is not None else None,
            )
        elif report:
            assert f"no eligible A-JOC candidate ({len(ids)} attempted)" in log
        return row


def replay(tools, work, path, voices, rate, trial):
    with TemporaryDirectory(dir=work) as td:
        tmp = Path(td)
        flags = trial["flags"]
        log, files = encode_both(tools, path, tmp, [*shlex.split(flags), "--estimate-quality"])
        if not files:
            assert log == trial["rejected"] and budget(log, rate) == trial["frame"], (trial, log)
            return trial
        assert "rejected" not in trial
        row, core, decoded = details(tools, tmp, voices, flags, log, files)
        assert row["frames"] == len(row["entries"]) == 18
        assert not row["lost"], (flags, row["lost"])
        assert len(core) == int(flags.split()[1]) and len(decoded) == len(voices)
        for k in ("minimum", "mean"):
            assert abs(trial[k] - row[k]) < 1e-4
        row["reported"] = [trial["minimum"], trial["mean"]]
        return row


def assess(requests, results):
    for tuning in (0, 1):
        manual = requests[f"5/{tuning}"]["selected"]
        balanced = requests[f"balanced/{tuning}"]["selected"]
        highest = requests[f"quality/{tuning}"]["selected"]
        entire = requests[f"quality/{tuning}"]["candidates"]
        assert bool(highest) == bool(balanced) == any("rejected" not in results[k] for k in entire)
        for mode in MODES:
            req = requests[f"{mode}/{tuning}"]
            selected = req["selected"]
            candidates = req["candidates"]
            if not selected:
                assert all("rejected" in results[k] for k in candidates)
                continue
            row = results[selected]
            assert row["hashes"] == req["hashes"] and row["predicted"] == req.pop("estimate")
            expected = (
                (requests[f"{mode}/0"]["selected"] if tuning else None)
                if mode.isnumeric()
                else (manual if mode == "balanced" else balanced)
            )
            assert expected == req["reference"], (mode, tuning, expected, req)
            if mode == "balanced":
                order = [str(t[0]) for t in req["ranking"]]
                winner = selected.split(".")[0]
                # 可用手动五路必先试，随后只试至首个达标布局。
                assert {t.split(".")[0] for t in candidates} == {"5", *order[: order.index(winner) + 1]}
            pool = entire if mode == "balanced" else candidates
            req["comparison"] = compare(results, selected, expected, pool)


def group(tools, work, split, case):
    count, rate = case
    voices = scenes(split, count)
    manifest = json.loads((HERE / "materials.json").read_text())[split]["scenes"][str(count)]
    assert (
        LENGTH == manifest["samples"]
        and sha(b"".join(v.signal.tobytes() for v in voices)) == manifest["pcm_sha256"]
    )
    lookup = {arg: k for width in WIDTHS for k, arg in profiles(width, rate).items()}
    records, requests = {}, {}
    with TemporaryDirectory(dir=work) as td:
        tmp = Path(td)
        path = materialize(tmp / "input", voices)
        assert sha(path.read_bytes()) == manifest["metadata_sha256"]
        for tuning, mode in itertools.product(SWITCHES, MODES):
            requests[f"{mode}/{int(tuning)}"] = request(tools, tmp, path, mode, rate, tuning, records, lookup)
        assert len(records) == 36 and len(requests) == 12
        results = {k: replay(tools, tmp, path, voices, rate, trial) for k, trial in records.items()}
    assess(requests, results)
    return {"cases": requests, "trials": results}


def main():
    p = argparse.ArgumentParser(description=__doc__)
    for name in ("encoder", "linux", "linux_bin", "probe", "cold", "work", "output"):
        p.add_argument(name, type=lambda x: Path(x).resolve())
    p.add_argument("--jobs", type=int, default=4)
    p.add_argument("--development", action="store_true")
    a = p.parse_args()
    tools = Tools(a.encoder, a.linux, a.probe, a.cold)
    groups = list(itertools.product(COUNTS, RATES))
    if a.development:
        groups = [(15, 128), (17, 1500), (20, 256)]
    split = "development" if a.development else "acceptance"
    metadata = {
        "split": split,
        "tools": fingerprint(
            ["selection", "programs", "estimates", "extensions", "reference"],
            [
                a.encoder,
                a.linux_bin,
                a.probe,
                a.cold,
                HERE / "calibration.json",
                HERE / "materials.json",
                HERE / "playback.json.gz",
            ]
            if not a.development
            else [
                a.encoder,
                a.linux_bin,
                a.probe,
                a.cold,
                HERE / "calibration.json",
                HERE / "materials.json",
            ],
        ),
    }
    rows = batch(
        a.jobs,
        a.output,
        metadata,
        [(f"{n}/{rate}", (n, rate)) for n, rate in groups],
        lambda case: group(tools, a.work, split, case),
        interval=1,
    )
    cases = [r for item in rows.values() for r in item["cases"].values()]
    assert len(cases) == (36 if a.development else 240)
    print(len(cases), "requests", sum(bool(r["selected"]) for r in cases), "encoded")


if __name__ == "__main__":
    main()
