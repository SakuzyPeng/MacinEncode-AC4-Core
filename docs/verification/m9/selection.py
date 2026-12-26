"""整片试编诊断、参数重放和独立质量比较。工具内部从不以显示精度代替实测值。"""

import itertools
import json
import re
import shlex
from pathlib import Path

import numpy as np
from audit import Spec, minimum, sha
from estimates import errors, quality
from measure import validate

WIDTHS = (5, 7, 9, 11)
HERE = Path(__file__).resolve().parent
LIMITS = json.loads((HERE / "calibration.json").read_text())
BUDGET = re.compile(
    r"frame (\d+) needs at least (\d+) bytes at every scale factor offset, more than its (\d+)-byte constant-rate budget"
)


def parse(log):
    trials = []
    layout_order = []
    chosen = reference = None
    for line in log.splitlines():
        if line.startswith("layout "):
            _, width, *parts = line.split()
            layout_order.append([int(width), *[float(p.split("=")[1]) for p in parts]])
        if line.startswith("trial "):
            msg, flags = line.split(" | ")
            _, i, state, detail = msg.split(" ", 3)
            assert int(i) == len(trials)
            trial = {"flags": flags}
            if state == "ok":
                worst, mean, count = [p.split("=")[1] for p in detail.split()]
                trial["bytes"] = int(count)
                trial["minimum"] = None if worst == "silent" else float(worst)
                trial["mean"] = None if mean == "silent" else float(mean)
            else:
                assert state == "rejected"
                at, why = detail.split(" ", 1)
                at = at.split("=")[1]
                trial.update(frame=None if at == "setup" else int(at), rejected=why)
            trials.append(trial)
        if line.startswith("selected trial "):
            summary, flags = line.split(" | ")
            i, count, scale = map(int, re.findall(r"\d+", summary))
            assert scale == 160 and count == len(trials) and trials[i]["flags"] == flags
            assert "rejected" not in trials[i] and chosen is None
            chosen = i
        if line.startswith("reference trial "):
            reference = int(line.split()[-1])
            assert "rejected" not in trials[reference]
    assert len({t["flags"] for t in trials}) == len(trials)
    assert (chosen is None) == all("rejected" in t for t in trials)
    for a, b in itertools.pairwise(layout_order):
        assert sum(a[1:]) <= sum(b[1:]) + 3e-12
    return trials, chosen, reference, layout_order


def option(args, key, default):
    return int(args[args.index(key) + 1]) if key in args else default


def spec_for(args, count, lfe=False):
    layout = option(args, "--core-channels", 5)
    return Spec(
        layout,
        count,
        option(args, "--md-compat", minimum(layout, count)),
        lfe,
        "aspx" if "--aspx" in args else "simple",
        option(args, "--cbr", 0),
        option(args, "--bands", 23),
        ("q",) if "--coarse" in args else (),
        "--oamd-reuse" in args,
    )


def encoded_grid(p):
    x, y, z = p
    raw = (31 * (x + 1), 31 * (1 - y), 15 * z)
    assert all(abs(round(c) - c) < 1e-9 for c in raw)
    return tuple(round(c) for c in raw)


def verify_trajectory(voices, frames, lfe=False):
    """从两份对象元数据中的上混块检查所有事件的采样、对象序号、增益和位置。"""
    required = {s for v in voices for s, _ in v.events}
    observed = set()
    for k, frame in enumerate(frames):
        for offset, ramp, values in frame.umx.blocks:
            sample = (k - 1) * 2048 + offset
            assert ramp == 0
            observed.add(sample)
            for i, (item, actual) in enumerate(zip(voices, values[int(lfe) :], strict=True)):
                pos = item.position
                for event, dst in item.events:
                    if event <= sample:
                        pos = dst
                assert (item.gain, encoded_grid(pos)) == actual, (k, sample, i, actual, pos)
    assert required <= observed, required - observed


def flags_check(args, spec, frames):
    for f in frames:
        p = f.dry
        assert p.decor == option(args, "--decorrelators", 0)
        assert p.starts == ((0, 16) if "--two-points" in args else (0,))
        assert all(x == ("--coarse" in args) for x in p.coarse)
        if "--absent" not in args:
            assert all(p.present)
        if "--sparse" not in args:
            assert not any(p.masks)
        if "--reduce-bands" not in args:
            assert all(x == spec.bands for x in p.bands)
        else:
            assert all(x <= spec.bands for x in p.bands)


def file_hashes(files):
    return {ext: sha(f.read_bytes()) for ext, f in files.items()}


def stats(values):
    valid = [(i, x) for i, x in enumerate(values) if x is not None]
    if not valid:
        return {"minimum": None, "mean": None, "worst": None}
    worst, value = min(valid, key=lambda p: p[1])
    return {"minimum": value, "mean": sum(x for _, x in valid) / len(valid), "worst": worst}


def details(tools, tmp, voices, flags, log, files, *, lfe=False, playback=False):
    args = shlex.split(flags)
    spec = spec_for(args, len(voices), lfe)
    size = len(voices[0].signal)
    result, (core, objects), frames = validate(tools, spec, files, log, tmp, size, playback=playback)
    verify_trajectory(voices, frames, lfe)
    flags_check(args, spec, frames)
    predicted = quality(log, size)
    full = objects[int(lfe) :]
    measured, gap = errors(voices, full, predicted)
    assert gap < 1e-4, (flags, gap)
    routing = re.search(
        r"adaptive routing \((\d+) blocks, (\d+) object-blocks, peak displacement ([\d.]+), peak diverted power ([\d.]+), level error ([\d.]+) dB, motion ([\d.]+)\)",
        log,
    )
    assert bool(routing) == ("--adaptive-downmix" in args)
    if routing:
        limits = LIMITS[f"{spec.width}-{spec.mode}"]["limits"]
        count, objects_used = map(int, routing.groups()[:2])
        shift, power, level, step = map(float, routing.groups()[2:])
        assert shift <= limits["direction"] and power <= limits["leak"]
        assert level <= limits["level_db"] and step <= limits["step"]
        result["routing"] = [count, objects_used, shift, power, level, step]
    # 以本体能量归一化，逐对象检查是否有解码输出。复杂混合的匹配强度另列，不等同于换列证据。
    src = np.stack([v.signal.astype("<f4") for v in voices]).astype(float)
    decoded = full.astype(float)
    active = [i for i, p in enumerate(predicted) if p is not None]
    missing = [i for i in active if not decoded[i].any()]
    if len(active) == len(voices):
        proj = (decoded @ src.T) / np.maximum(np.linalg.norm(src, axis=1), 1e-100)
        winners = abs(proj).argmax(axis=1)
        result["stronger_other"] = [i for i, j in enumerate(winners) if i != j]
    result.update(
        flags=flags, predicted=predicted, measured=measured, max_error_db=gap, lost=missing, **stats(measured)
    )
    return result, core, objects


def compare(rows, selected, reference, candidates):
    """最高质量允许另一个合格候选实测更好。最差值或均值低于参照分别作为失败。"""
    winner = rows[selected]
    floor = rows[reference] if reference is not None else None
    if floor:
        assert winner["minimum"] >= floor["minimum"], ("minimum", selected, reference)
        assert winner["mean"] >= floor["mean"], ("mean", selected, reference)
    eligible = [
        i
        for i in candidates
        if "rejected" not in rows[i] and (not floor or rows[i]["minimum"] >= floor["minimum"])
    ]
    assert selected in eligible
    best = max(eligible, key=lambda i: (rows[i]["mean"], i == selected))
    diff = rows[best]["mean"] - winner["mean"]
    out = {
        "eligible": len(eligible),
        "measured_best": best,
        "mean_gap_db": diff,
        "rank": 1 + sum(rows[i]["mean"] > winner["mean"] for i in eligible),
    }
    if floor:
        out.update(
            minimum_change_db=winner["minimum"] - floor["minimum"],
            mean_change_db=winner["mean"] - floor["mean"],
            changes_db=[x - y for x, y in zip(winner["measured"], floor["measured"], strict=True)],
        )
    return out
