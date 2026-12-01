"""复用 check_m3_levels.py 的共享环绕流，在原核心上交换弱对象行并测量等幅反相系数。"""
import argparse
from pathlib import Path
from tempfile import TemporaryDirectory

import numpy as np

from wire import band_map, dense_bits, forge, parse, render, save, sync_file, track
from check_ajoc_dry_quantization import STEP, gains
from check_m2_short_timing import executable

WINDOW = slice(16384, 32768)
HZ = 7312.5
BASIS = np.exp(-2j * np.pi * HZ * np.arange(WINDOW.stop - WINDOW.start) / 48000)


def rms(x):
    return float(np.sqrt(np.mean(x * x)))


def stats(x, ref):
    mark = np.mean(x * BASIS) * 2
    reference = np.mean(ref * BASIS) * 2
    return dict(marker_pcm16=round(abs(mark), 5), relative_db=round(20 * np.log10(abs(mark / reference)), 5),
                relative_phase_deg=round(np.angle(mark / reference, deg=True), 5),
                rms_error_pcm16=round(rms(x - ref), 5))


def difference(drp, path, core=False):
    window = render(drp, path, core)[WINDOW].astype(float)
    return window[:, 4] - window[:, 5]


def essence(probe, tmp, frames, count):
    return forge(probe, tmp, frames, count)[0][WINDOW, 0].astype(float) * 32768


def run(work, trace, probe, drp, tmp):
    pairs, solo_ess, solo_drp = {}, {}, {}
    result = {}
    pan = gains(25 / 62, 0.5)
    ideal = 1 / (pan[3] - pan[4])
    band = int(band_map()[int(HZ // 375)])
    for cap, stem in [(160, "shared-surround"), (136, "shared-surround-136")]:
        source = work / "baseline"
        raw, pairs[cap], _ = track(trace, source / (stem + "-pair.ac4"))
        solo, _, _ = track(trace, source / (stem + "-solo.ac4"))
        solo_ess[cap] = essence(probe, tmp, solo, 1)
        solo_drp[cap] = difference(drp, source / (stem + "-solo.ac4"))
        core_solo = difference(drp, source / (stem + "-solo.ac4"), True)
        core_pair = difference(drp, source / (stem + "-pair.ac4"), True)
        # 报告跨十帧的相同索引，测量窗的稳态正弦也覆盖在这一段。
        surrounds = {tuple(f.indices[0, 3:, band]) for f in pairs[cap][5:16]}
        assert len(surrounds) == 1
        result[cap] = dict(weak_marker_band=band, ls_rs_indices=list(map(int, surrounds.pop())),
                           ac41_bytes=(source / (stem + "-pair.ac4")).stat().st_size,
                           solo=stats(solo_ess[cap], solo_ess[cap]), muted_rms_pcm16=round(rms(solo_ess[cap]), 5),
                           core_ls_minus_rs=stats(core_pair, core_solo), controls={})
        assert [f.assemble() for f in pairs[cap]] == raw

    for cap, original in pairs.items():
        def measure(label, weak_rows):
            raw = []
            targets = []
            for f, row in zip(original, weak_rows, strict=True):
                q = f.indices.copy()
                q[0] = row
                raw.append(f.assemble(dry=dense_bits(q)))
                targets.append(q)
            path = tmp / f"{label}-{cap}.ac4"
            digest = sync_file(path, raw)
            for f, target, check in zip(original, targets, parse(trace, raw), strict=True):
                assert (check.core, check.after_dry, check.metadata, check.presentation, check.prefix) == (
                    f.core, f.after_dry, f.metadata, f.presentation, f.prefix)
                np.testing.assert_array_equal(check.indices, target)
            x = essence(probe, tmp, raw, 2)
            result[cap]["controls"][label] = dict(ac41_sha256=digest, weak=stats(x, solo_ess[cap]),
                rendered_ls_minus_rs=stats(difference(drp, path), solo_drp[cap]))
            return x

        def constant(left, right):
            q = np.full((5, 23), 50, dtype=np.uint8)
            q[3], q[4] = 50 + left, 50 + right
            return [q] * len(original)

        for donor, frames in pairs.items():
            measure(f"row-from-{donor}", [f.indices[0] for f in frames])
        diff = measure("unit-difference", constant(10, -10))
        total = measure("unit-sum", constant(10, 10))
        # 用和、差两次实解构成基底。穷举两列所有 101² 个常数索引，保留符号、相位和带外波形误差。
        basis = np.column_stack((total, diff)) / 20
        gram = basis.T @ basis
        cross = basis.T @ solo_ess[cap]
        steps = np.arange(-50, 51)
        left, right = np.meshgrid(steps, steps, indexing="ij")
        weights = np.stack((left + right, left - right), axis=-1)
        cost = np.sum((weights @ gram) * weights, axis=-1) - 2 * (weights @ cross)
        i, j = np.unravel_index(np.argmin(cost), cost.shape)
        best = int(steps[i]), int(steps[j])
        result[cap]["best_constant_indices_in_window"] = [50 + v for v in best]
        actual = measure("best-constant-pair", constant(*best))
        assert np.max(np.abs(actual - basis @ weights[i, j])) < 0.01
        rounded = round(ideal / STEP)
        measure("unquantized-core-inverse-rounded", constant(rounded, -rounded))
    return dict(window=[WINDOW.start, WINDOW.stop], ideal_unencoded_multiplier=round(ideal, 8), caps=result)


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("work", type=Path)
    p.add_argument("trace", type=executable)
    p.add_argument("forge", type=executable)
    p.add_argument("--drp", type=executable, default="drp")
    a = p.parse_args()
    with TemporaryDirectory(dir=a.work) as directory:
        save(a.work / "surround.json", run(a.work.resolve(), a.trace, a.forge, a.drp, Path(directory).resolve()))
