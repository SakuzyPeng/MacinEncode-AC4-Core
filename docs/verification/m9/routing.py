"""M9-10 固定分配和自适应分配比较。使用冻结门限，独立于标定信号。"""

import argparse
import json
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from tempfile import TemporaryDirectory

import numpy as np
from audit import Spec, minimum, save
from calibrate import spatial
from extensions import snr
from materials import RATE, Voice
from measure import Tools, markers, run_scene

LIMITS = json.loads(Path(__file__).with_name("calibration.json").read_text())
LENGTH = 28672


def scene(n, kind):
    # 频率为 512 点窗格的第 28、30 格，未用作声像标定信号。
    freqs = [2625, 2812.5]
    t = np.arange(LENGTH) / RATE
    scales = [0.025, 0.00625 if kind in ("weak", "noise-weak") else 0.025]
    base = [a * np.sin(2 * np.pi * f * t) for a, f in zip(scales, freqs, strict=True)]
    if kind.startswith("noise"):
        rng = np.random.default_rng(281 + n)
        base = [a * 0.48 * rng.standard_normal(LENGTH) for a in scales]
    if kind == "onset":
        base[1][:8192] = 0
        base[1][20480:] = 0
    if kind == "cancel":
        base[1] = -base[0]
    items = [Voice(x, (0, 1, 0)) for x in base]
    if kind == "jump":
        items[1] = Voice(base[1], (0, 1, 0), ((16385, (-1, 0, 1)),))
    return items, freqs, scales


def audit(tools, work, cfg, playback):
    n, rate, kind = cfg
    data, freqs, amp = scene(n, kind)
    spec = Spec(n, 2, minimum(n, 2), rate=rate, bands=7, linked=True)
    options = ["--sparse", "--absent", "--time-diff", "--oamd-reuse", "--iframe-interval", "4"]
    if kind in ("onset", "jump"):
        options += ["--smoothing", "3", "--two-points"]
    rows = {}
    for name in ("fixed", "adaptive"):
        flags = options + (["--adaptive-downmix"] if name == "adaptive" else [])
        with TemporaryDirectory(dir=work) as td:
            row, (core, objects), frames = run_scene(tools, Path(td), data, spec, flags, playback=playback)
        if kind == "cancel":
            assert not core.any() and not objects.any()
        else:
            row["snr"] = [snr(src.signal, obj) for src, obj in zip(data, objects, strict=True)]
            if kind in ("equal", "weak", "onset"):
                # 起停时只检查连续发声的标记。静止段两个标记都检查。
                amount = 1 if kind == "onset" else 2
                values = spatial(core, freqs[:amount], [2] * amount, n, amp[:amount])
                limits = LIMITS[f"{n}-simple"]["limits"]
                row["space"] = values
                assert all(value <= limits[key] for key, value in values.items()), (cfg, name, values)
            if kind in ("equal", "weak"):
                row["markers"] = markers(objects[:, 4096:-4096], freqs, np.array(amp), must_match=False)
            if kind == "jump":
                assert 9 not in row["entries"] and frames[9].umx.blocks[0][0] == 1
                row["jump_snr"] = [
                    snr(a.signal[16384:18432], b[16384:18432]) for a, b in zip(data, objects, strict=True)
                ]
            if kind == "onset":
                assert not objects[1, :4096].any() and objects[1, 12288:16000].any()
        rows[name] = row
    before, after = rows.values()
    assert before["entries"] == after["entries"]
    if kind == "cancel":
        assert before["hashes"] == after["hashes"]
    else:
        rows["minimum_gain_db"] = min(after["snr"]) - min(before["snr"])
        rows["mean_gain_db"] = sum(after["snr"]) / 2 - sum(before["snr"]) / 2
        if kind in ("equal", "weak"):
            assert rows["mean_gain_db"] > 0 and rows["minimum_gain_db"] >= 0, cfg
            assert after["markers"]["max_leak_db"] < before["markers"]["max_leak_db"]
    return f"{n}-{rate}-{kind}", rows


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    for name in ["encoder", "linux", "probe", "cold", "work", "output"]:
        p.add_argument(name, type=lambda x: Path(x).resolve())
    p.add_argument("--jobs", type=int, default=3)
    p.add_argument("--play", action="store_true")
    a = p.parse_args()
    tools = Tools(a.encoder, a.linux, a.probe, a.cold)
    cases = [(n, 256, kind) for n in (5, 7, 9, 11) for kind in ("equal", "weak", "onset", "jump", "cancel")]
    cases.extend((5, kbps, kind) for kbps in (128, 192, 256, 768) for kind in ("noise", "noise-weak"))
    cases.extend((5, kbps, kind) for kbps in (128, 192, 768) for kind in ("equal", "weak"))
    with ThreadPoolExecutor(a.jobs) as pool:
        output = dict(pool.map(lambda c: audit(tools, a.work, c, a.play), cases))
    save(a.output, output)
