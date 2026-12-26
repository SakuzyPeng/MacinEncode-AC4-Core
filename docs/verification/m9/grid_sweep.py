"""实际编码目标邻格，逐对象比较混音前的核心列与独立声像。每一段用不重叠的 512 点投影。"""

import argparse
from fractions import Fraction
from pathlib import Path
from tempfile import TemporaryDirectory

import numpy as np
from audit import save
from materials import RATE, Voice, materialize
from measure import Tools, encode_both
from reference import anchors, gains, grid_position
from selection import LIMITS, WIDTHS, details

SEGMENT = 12288
WINDOW = 512
AMP = 0.014
OFFSETS = ((0, 0, 0), (1, 0, 0), (-1, 0, 0), (0, 1, 0), (0, -1, 0), (0, 0, 1), (0, 0, -1), (0, 0, 0))


def material(n):
    tags = 5 + 7 * np.arange(n)
    length = len(OFFSETS) * SEGMENT
    time = np.arange(length) / RATE
    positions = []
    voices = []
    for obj, bin_id in enumerate(tags):
        x, y, z = grid_position(n, obj)
        points = []
        for dx, dy, dz in OFFSETS:
            pos = (x + Fraction(dx, 31), y + Fraction(dy, 31), z + Fraction(dz, 15))
            points.append(tuple(max(-1, min(1, c)) for c in pos))
        events = tuple((i * SEGMENT, p) for i, p in enumerate(points) if i > 0 and p != points[i - 1])
        positions.append(points)
        signal = AMP * np.sin(2 * np.pi * bin_id * RATE / WINDOW * time + obj / 7)
        voices.append(Voice(signal.astype("<f4"), points[0], events))
    return voices, tags, positions


def projection(n, core, tags, points):
    errors = []
    for j in range(len(OFFSETS)):
        signal = core[:, j * SEGMENT + 4096 : (j + 1) * SEGMENT - 4096].astype(float)
        frames = signal.reshape(n, -1, WINDOW)
        power = abs(np.fft.rfft(frames, axis=-1)[:, :, tags] * (2 / WINDOW)) ** 2
        total = power.sum(axis=0)
        assert np.all(total > 0)
        expected = np.stack([gains(n, path[j]) ** 2 for path in points], axis=-1)
        diff = power / total - expected[:, None, :]
        errors.append((diff, total))
    diff = np.concatenate([e[0] for e in errors], axis=1)
    total = np.concatenate([e[1] for e in errors], axis=0)
    center = np.einsum("kti,kd->tid", diff, anchors(n))
    return {
        "direction": float(np.linalg.norm(center, axis=-1).max()),
        "leak": float(np.max(np.sum(abs(diff), axis=0) / 2)),
        "level_db": float(np.max(abs(10 * np.log10(total / AMP**2)))),
        "step": float(np.max(np.sum(abs(np.diff(diff, axis=1)), axis=0) / 2)),
    }


def run(tools, work, n, mode):
    voices, tags, positions = material(n)
    flags = f"--core-channels {n} --cbr 1500 --bands 23 --adaptive-downmix --sparse --absent --oamd-reuse --time-diff --iframe-interval 6"
    if mode == "aspx":
        flags += " --aspx"
    with TemporaryDirectory(dir=work) as folder:
        tmp = Path(folder)
        path = materialize(tmp / "input", voices)
        log, files = encode_both(tools, path, tmp, [*flags.split(), "--estimate-quality"])
        assert files, log
        row, core, _ = details(tools, tmp, voices, flags, log, files)
        assert not row["routing"][0] and not row["lost"]
        assert not row["stronger_other"]
        metrics = projection(n, core, tags, positions)
        limits = LIMITS[f"{n}-{mode}"]["limits"]
        assert all(v <= limits[k] for k, v in metrics.items()), (n, mode, metrics)
        # 上方两列、侧方与后角分别交换，再测试末列被删除。
        pair = {5: (0, 1), 7: (5, 6), 9: (5, 7), 11: (3, 9)}[n]
        altered = core.copy()
        altered[list(pair)] = core[list(reversed(pair))]
        swapped = projection(n, altered, tags, positions)
        assert swapped["direction"] > limits["direction"] and swapped["leak"] > limits["leak"]
        altered = core.copy()
        altered[-1] = 0
        missing = projection(n, altered, tags, positions)
        assert missing["level_db"] > limits["level_db"]
        row.update(
            metrics=metrics,
            swapped_direction=swapped["direction"],
            missing_level_db=missing["level_db"],
            unique_positions=sum(len(set(path)) for path in positions),
            object_windows=n * len(OFFSETS) * 8,
        )
        return row


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    for key in ("encoder", "linux", "probe", "cold", "work", "output"):
        p.add_argument(key, type=lambda x: Path(x).resolve())
    a = p.parse_args()
    tools = Tools(a.encoder, a.linux, a.probe, a.cold)
    rows = {}
    for n in WIDTHS:
        for mode in ("simple", "aspx"):
            key = f"{n}/{mode}"
            rows[key] = run(tools, a.work, n, mode)
            print(key, rows[key]["metrics"], flush=True)
    save(a.output, rows)
