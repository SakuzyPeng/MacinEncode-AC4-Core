"""M9 定向补测。配置拒绝、播放目标、锁定参数、声像、静音、片尾排空和重放。"""

import argparse
import re
import shlex
from pathlib import Path
from tempfile import TemporaryDirectory

import numpy as np
from audit import save
from calibrate import spatial
from estimates import quality
from materials import RATE, Voice, materialize, scenes
from measure import Tools, encode_both, validate
from playback import inputs
from routing import scene
from selection import LIMITS, WIDTHS, details, parse, spec_for


def drain():
    # 输入长 2688，输出恰好三帧。最后五次位置跳变都在最后一帧的 OAMD 中。
    times = np.arange(2688)
    signal = 0.01 * np.sin(2 * np.pi * 750 * times / RATE)
    signal[2048:] = 0
    events = tuple((2048 + 32 * i, (1 - 2 * (i % 2), -1 + 2 * (i % 2), i % 2)) for i in range(2, 7))
    return [Voice(signal if j == 0 else signal * 0, (-1, 1, 1), events) for j in range(6)]


def choice(tools, work, voices, command, low=None, *, play=False):
    args = shlex.split(command) + ["--report-candidates", "--estimate-quality"]
    with TemporaryDirectory(dir=work) as td:
        tmp = Path(td)
        path = materialize(tmp / "in", voices, low)
        log, files = encode_both(tools, path, tmp, args)
        assert files, (command, log[:300])
        rows, winner, ref, rank = parse(log)
        selected = rows[winner]["flags"]
        row, core, objects = details(
            tools, tmp, voices, selected, log, files, lfe=low is not None, playback=play
        )
        # 只给出选中方案的选项，关闭搜索，重新生成文件。
        second = tmp / "manual"
        second.mkdir()
        _, replayed = encode_both(tools, path, second, shlex.split(selected))
        assert replayed and all(replayed[e].read_bytes() == f.read_bytes() for e, f in files.items())
        row.update(request=command, trials=rows, ranking=rank, selected=winner, reference=ref)
    return row, core, objects


def no_files(tools, work, voices, command, reason):
    with TemporaryDirectory(dir=work) as td:
        tmp = Path(td)
        path = materialize(tmp / "in", voices)
        log, files = encode_both(tools, path, tmp, shlex.split(command))
        assert files is None and re.search(reason, log), (command, log[:400])
        return {"request": command, "error": log}


def failure_cases(tools, work):
    few = inputs(7, 2)[0]
    many = inputs(11, 20)[0]
    broken = np.zeros(3073)
    broken[-1] = np.nan
    yield "nonfinite", [Voice(broken, (0, 1, 0))], "--core-channels quality --auto-tune", r"3072.*finite"
    yield (
        "after-eof",
        [Voice(broken[:-1], (0, 1, 0), ((3072, (1, 0, 0)),))],
        "--core-channels balanced",
        r"3072",
    )
    yield "overflow", scenes("development", 20, overflow=True), "--core-channels quality", r"10016"
    yield "twenty-one", many + [few[0]], "--core-channels quality --auto-tune", r"21.*20"
    yield "mutually-exclusive", few, "--core-channels quality --decorrelators 1 --reduce-bands", r"decorrelat"
    yield "low-level", few, "--core-channels 11 --md-compat 3", r"no lower than 7"
    yield "unknown-version", few, "--core-channels 7 --playback drp-unknown", r"unknown --playback"
    yield "unmeasured", few, "--playback drp-default", r"unverified"
    yield "manual-11", few, "--core-channels 11 --playback drp-default", r"silent.*11-channel"
    for n in (18, 19, 20):
        for kind in ("5", "balanced", "quality"):
            mode = {18: "drp-default", 19: "drp-core", 20: "drp-objects"}[n]
            yield (
                f"strict-{n}-{kind}",
                many[:n],
                f"--core-channels {kind} --auto-tune --playback {mode}",
                rf"silent.*{n} objects, md_compat 7",
            )
    yield (
        "reserved-default",
        many,
        "--core-channels balanced --md-compat 4 --playback drp-default",
        r"silent.*md_compat 4",
    )
    yield "all-first", few, "--core-channels quality --cbr 1 --report-candidates", r"frame 0 needs at least"
    yield (
        "all-last",
        drain(),
        "--core-channels quality --cbr 40 --bands 7 --sparse --absent --report-candidates",
        r"frame 2 needs at least",
    )
    yield (
        "fixed-23",
        scenes("development", 20),
        "--core-channels 7 --cbr 256 --auto-tune --bands 23 --keep coarse,two-points,decorrelators,smoothing --report-candidates",
        r"frame 5 needs at least",
    )


def gain_change(tools, work, width):
    t = np.arange(32768) / RATE
    signal = 0.015 * np.sin(2 * np.pi * 1500 * t)
    # 第二路从采样 8192 静音，采样 20480 恢复。原始 WAV 保持连续。
    voices = [Voice(signal, (0, 1, 0)), Voice(0.014 * np.sin(2 * np.pi * 1687.5 * t), (0, 1, 0))]
    opts = f"--core-channels {width} --cbr 256 --adaptive-downmix --bands 7 --sparse --absent --smoothing 3 --iframe-interval 4 --time-diff --oamd-reuse --estimate-quality"
    with TemporaryDirectory(dir=work) as td:
        tmp = Path(td)
        path = materialize(tmp / "input", voices)
        with path.open("a") as src:
            src.write("event 8192 0 gain -inf\nevent 20480 0 gain 0\n")
        flags = shlex.split(opts)
        log, files = encode_both(tools, path, tmp, flags)
        assert files, log
        spec = spec_for(flags, len(voices))
        row, (_, decoded), frames = validate(tools, spec, files, log, tmp, len(t), playback=False)
        state = {
            s + (k - 1) * 2048: props[1][0] for k, f in enumerate(frames) for s, r, props in f.umx.blocks
        }
        assert state[8192] == "-inf" and state[20480] == 0
        assert not decoded[1, 13312:17408].any()
        assert decoded[1, 24576:30720].any()
        pred = quality(log, len(t))
        for i, v in enumerate(voices):
            active = (np.arange(len(t)) < 8192) | (np.arange(len(t)) >= 20480) if i else np.ones(len(t), bool)
            original = v.signal.astype("<f4").astype(float)[active]
            output = decoded[i, active].astype(float)
            true = 10 * np.log10(np.sum(original**2) / np.sum((original - output) ** 2))
            assert abs(true - pred[i]) < 1e-4
        row.update(
            request=opts,
            predicted=pred,
            muted_peak=float(abs(decoded[1, 13312:17408]).max()),
            recovered_peak=float(abs(decoded[1, 24576:30720]).max()),
        )
    return row


def run(tools, work):
    accepted, rejected = {}, {}
    for name, voices, cmd, why in failure_cases(tools, work):
        row = no_files(tools, work, voices, cmd, why)
        if name in ("all-first", "all-last", "fixed-23"):
            trials, selected, _, _ = parse(row["error"])
            expected = {"all-first": 0, "all-last": 2, "fixed-23": 5}[name]
            assert selected is None and trials and all(t["frame"] == expected for t in trials)
            if name == "fixed-23":
                assert all("--bands 23" in t["flags"] and "--core-channels 7 " in t["flags"] for t in trials)
            else:
                assert len(trials) == 4
        rejected[name] = row
    print(len(rejected), "negative cases passed", flush=True)
    for width in WIDTHS:
        accepted[f"gain-{width}"] = gain_change(tools, work, width)
    row, _, _ = choice(tools, work, drain(), "--core-channels balanced --cbr 45 --bands 7 --sparse --absent")
    assert row["frames"] == 3 and row["ranking"][0][0] == 9 and row["flags"].startswith("--core-channels 5 ")
    assert any(t.get("frame") == 2 and "261 bytes" in t["rejected"] for t in row["trials"])
    accepted["drain-retry"] = row
    voices = inputs(7, 7)[0]
    locked = "--core-channels 7 --cbr 256 --auto-tune --bands 23 --iframe-interval 4 --time-diff --oamd-reuse --keep coarse,decorrelators,smoothing"
    row, _, _ = choice(tools, work, voices, locked)
    assert any("--two-points" in t["flags"] for t in row["trials"])
    for trial in row["trials"]:
        assert all(
            k in trial["flags"]
            for k in (
                "--core-channels 7 ",
                "--bands 23",
                "--iframe-interval 4",
                "--time-diff",
                "--oamd-reuse",
            )
        )
        assert not any(k in trial["flags"] for k in ("--coarse", "--decorrelators", "--smoothing"))
    accepted["locked"] = row

    silent = [Voice(np.zeros(4097), (-1, 1, 1))]
    row, core, objects = choice(tools, work, silent, "--core-channels quality --auto-tune")
    assert row["predicted"] == [None] and not core.any() and not objects.any()
    accepted["silent"] = row
    row, core, objects = choice(
        tools, work, scene(7, "cancel")[0], "--core-channels quality --bands 7 --cbr 256"
    )
    assert row["lost"] == [0, 1] and row["measured"] == [0.0, 0.0] and not core.any() and not objects.any()
    accepted["cancelled"] = row
    print("tail, locking, muting and cancellation passed", flush=True)
    for n, mode, opts in [
        (15, "quality", "--md-compat 3 --auto-tune --playback drp-default"),
        (16, "balanced", "--playback drp-core"),
        (17, "quality", "--playback drp-objects"),
        (18, "balanced", "--playback iclforge-core"),
        (19, "quality", "--playback iclforge-objects"),
        (20, "quality", "--aspx --md-compat 4 --playback drp-objects"),
    ]:
        voices, _, low = inputs(9, n)
        opts = f"--core-channels {mode} --cbr {256 if n == 15 else 768} " + opts
        row, _, _ = choice(tools, work, voices, opts, low if n == 20 else None, play=True)
        spec = spec_for(shlex.split(row["flags"]), n)
        assert not row["lost"] and spec.objects == n
        if n <= 17:
            assert spec.width < 11 and spec.level == 3 and all(row["drp_nonzero"].values())
            assert any("11 " in t["flags"] and t.get("frame", "ok") is None for t in row["trials"])
        elif n < 20:
            assert spec.level == 7 and not any(row["drp_nonzero"].values())
        else:
            assert spec.level == 4
            assert all(
                (count > 0) == (not tag.endswith("/default")) for tag, count in row["drp_nonzero"].items()
            )
        accepted[f"target-{n}"] = row
        print(n, "objects", row["flags"], flush=True)
    for mode in ("balanced", "quality"):
        for aspx in (False, True):
            voices, freq, amp = scene(5, "weak")
            cmd = f"--core-channels {mode} --cbr 256 --bands 7 --auto-tune" + (" --aspx" if aspx else "")
            row, core, _ = choice(tools, work, voices, cmd)
            spec = spec_for(shlex.split(row["flags"]), 2)
            values = spatial(core, freq, [2, 2], spec.width, amp)
            limits = LIMITS[f"{spec.width}-{spec.mode}"]["limits"]
            assert all(v <= limits[k] for k, v in values.items()), (cmd, values)
            row["space"] = values
            accepted[f"{mode}-{spec.mode}"] = row
    return {"accepted": accepted, "rejected": rejected}


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    for name in ("encoder", "linux", "probe", "cold", "work", "output"):
        p.add_argument(name, type=lambda x: Path(x).resolve())
    a = p.parse_args()
    out = run(Tools(a.encoder, a.linux, a.probe, a.cold), a.work)
    save(a.output, out)
    print(len(out["accepted"]), "positive cases", len(out["rejected"]), "refusals")
