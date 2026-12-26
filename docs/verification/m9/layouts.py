"""M9-3 至 M9-5 的 SIMPLE 独立验收。"""

import argparse
from concurrent.futures import ThreadPoolExecutor
from dataclasses import replace
from pathlib import Path
from tempfile import TemporaryDirectory

import numpy as np
from audit import Spec, minimum, save
from materials import RATE, Voice, materialize
from measure import Tools, encode_both, markers, run_scene
from reference import grid_position, probe_matrix

LENGTH = 24576
STEADY = slice(4096, 20480)
AMP = 0.075


def tones(n, length=LENGTH, amp=AMP):
    t = np.arange(length) / RATE
    return [Voice(amp * np.sin(2 * np.pi * (i + 1) * 750 * t), grid_position(n, i)) for i in range(n)]


def controls(n, name):
    voices = tones(n)
    if name == "columns":
        return voices
    if name == "impulses":
        signals = np.zeros((n, (n + 1) * 4096))
        for i, row in enumerate(signals):
            row[2048 + 4096 * i] = 0.125
        return [replace(v, signal=row) for row, v in zip(signals, voices, strict=True)]
    if name == "motion":
        # 7 路地面到顶中，9 路顶前到顶后，11 路侧方到后角。
        a, b = {5: (0, 3), 7: (3, 5), 9: (5, 7), 11: (3, 9)}[n]
        start = voices[a].position
        end = voices[b].position
        src = 0.08 * np.sin(2 * np.pi * 1500 * np.arange(LENGTH) / RATE)
        return [Voice(src, start, ((8193, end), (16384, start)))]
    if name in ("height", "coincident"):
        t = np.arange(LENGTH) / RATE
        return [
            Voice(0.025 * np.sin(2 * np.pi * f * t), (-1, 0, int(name == "height" and i == 1)))
            for i, f in enumerate((1500, 1687.5))
        ]
    raise ValueError(name)


def verify(tools, work, n, name, level):
    signals = controls(n, name)
    spec = Spec(n, len(signals), level or minimum(n, len(signals)))
    options = ["--md-compat", str(level)] if level else []
    with TemporaryDirectory(dir=work) as tmp:
        row, (core, objects), frames = run_scene(tools, Path(tmp), signals, spec, options)
    row["level"] = spec.level
    if name == "columns":
        frequencies = 750 * np.arange(1, n + 1)
        for kind, data in zip(("core", "objects"), (core, objects), strict=True):
            part = data[:, STEADY]
            result = markers(part, frequencies, AMP)
            assert result["max_level_error_db"] <= 0.10 and result["max_leak_db"] <= -60
            row[kind] = result
            swapped = part.copy()
            swapped[[0, -1]] = part[[-1, 0]]
            assert probe_matrix(swapped, frequencies)[1] == [0, n - 1]
    elif name == "impulses":
        target = np.arange(n) * 4096 + 2048
        for data in (core, objects):
            assert np.array_equal(np.argmax(abs(data), axis=1), target)
        row["peaks"] = target.tolist()
    elif name == "motion":
        a, b = {5: (0, 3), 7: (3, 5), 9: (5, 7), 11: (3, 9)}[n]
        peak = [int(np.argmax(np.linalg.norm(core[:, s : s + 4096], axis=1))) for s in (2048, 10240, 18432)]
        assert peak == [a, b, a], (peak, a, b)
        assert 5 not in row["entries"] and 6 in row["entries"]
        assert frames[5].umx.blocks[0][0] == 1
        row["moving_columns"] = peak
    else:
        res = markers(objects[:, STEADY], [1500, 1687.5], 0.025, must_match=False)
        row["objects"] = res
        if name == "height" and n > 5:
            assert not res["wrong"] and res["max_leak_db"] <= -60, res
    return row


def main():
    p = argparse.ArgumentParser(description=__doc__)
    for name in ["encoder", "linux", "probe", "cold", "work", "output"]:
        p.add_argument(name, type=lambda x: Path(x).resolve())
    p.add_argument("--jobs", type=int, default=4)
    a = p.parse_args()
    tools = Tools(a.encoder, a.linux, a.probe, a.cold)
    cases = [
        (n, name, 0)
        for n in [5, 7, 9, 11]
        for name in ["columns", "impulses", "motion", "height", "coincident"]
    ]
    cases.extend([(5, "columns", 3), (7, "columns", 3), (11, "columns", 4)])

    def worker(cfg):
        n, name, level = cfg
        key = f"{n}-{name}-{level or 'minimum'}"
        try:
            return key, verify(tools, a.work, n, name, level)
        except Exception as exc:
            raise RuntimeError(key) from exc

    with ThreadPoolExecutor(a.jobs) as pool:
        results = dict(pool.map(worker, cases))
    # 保留首批重叠的全带脉冲拒绝记录。不能用加长间隔的正例覆盖。
    signals = np.zeros((7, LENGTH))
    for i, signal in enumerate(signals):
        signal[2048 + i * 1536] = 0.5
    with TemporaryDirectory(dir=a.work) as td:
        work = Path(td)
        scene = materialize(
            work / "scene", [replace(v, signal=x) for v, x in zip(tones(7), signals, strict=True)]
        )
        error, files = encode_both(tools, scene, work, ["--core-channels", "7", "--bands", "23"])
        assert files is None and "frame 4: substreams total 9208 bytes" in error
    save(a.output, {"accepted": results, "rejected": {"7-overlapping-impulses": error}})


if __name__ == "__main__":
    main()
