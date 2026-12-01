"""扫描固定中置的全部 OAMD 整数增益，核对可表示性、实际索引、诊断和 DRP 呈现电平。"""
import argparse
from pathlib import Path
from tempfile import TemporaryDirectory

import numpy as np

from wire import band_map, forge, render, save, track
from check_ajoc_dry_quantization import LEVELS, REGULARIZATION, THRESHOLD_DB, marker_reference
from check_m2_short_timing import executable
from check_m3_levels import CENTRE, RATE, db, encode, markers


def sweep(encoder, trace, probe, drp, work):
    rows = []
    band = band_map()[int(4500 // 375)]
    for gain_db in range(-49, 16):
        gain = 10 ** (gain_db / 20)
        peak = min(16000, 1200 / gain)
        expected, predicted = marker_reference([0, 0, 1, 0, 0], gain, REGULARIZATION)
        # 不预设“取最近索引”能使 dB 误差最小，独立枚举所有可用的正系数。
        best_db = min((20 * np.log10(gain * q) for q in LEVELS if q > 0), key=abs)
        with TemporaryDirectory(dir=work) as scratch:
            tmp = Path(scratch)
            source = [(CENTRE, gain_db, 4500, peak, "sin")]
            scene, hashes, warning = encode(tmp, encoder, "gain", RATE, source)
            raw, frames, _ = track(trace, scene)
            np.testing.assert_array_equal([f.indices[0, :, band] for f in frames[5:16]], [expected] * 11)
            if abs(predicted) > THRESHOLD_DB:
                message = f"object 0 at gain {gain_db:+d} dB, first frame 0: predicted level deviation {predicted:+.3f} dB"
                assert len(warning.splitlines()) == 1 and message in warning
            else:
                assert not warning
            _, _, events, _ = forge(probe, tmp, raw, 1)
            assert events and all(float(e[4]) == gain_db for e in events)
            output = render(drp, scene.with_suffix(".ac4"))
            amplitude = markers(output, 16384, 32768, [4500])[0, 2]
            measured = float(db(amplitude, peak * gain)) if amplitude else None
            rows.append(dict(gain_db=gain_db, target_peak_pcm16=round(peak * gain, 6),
                             centre_index=expected[2], predicted_db=round(predicted, 6),
                             best_representable_db=round(best_db, 6), reported=bool(warning),
                             drp_db=None if measured is None else round(measured, 6), ac41_sha256=hashes[".ac4"]))
            assert (abs(best_db) <= THRESHOLD_DB) == (abs(predicted) <= THRESHOLD_DB)
            assert (measured is not None and abs(measured) <= THRESHOLD_DB) == (abs(best_db) <= THRESHOLD_DB)
    with TemporaryDirectory(dir=work) as scratch:
        tmp = Path(scratch)
        scene, _, warning = encode(tmp, encoder, "muted", RATE, [(CENTRE, "-inf", 4500, 12000, "sin")])
        raw, frames, _ = track(trace, scene)
        assert not warning and all((f.indices == 50).all() for f in frames)
        assert not np.any(render(drp, scene.with_suffix(".ac4")))
        ess, mix, _, _ = forge(probe, tmp, raw, 1)
        assert not np.any(ess) and not np.any(mix)
    return dict(scale_factor_ceiling=160, window=[16384, 32768], muted_frames=len(frames), rows=rows)


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("work", type=Path)
    for tool in ("encoder", "trace", "forge"):
        p.add_argument(tool, type=executable)
    p.add_argument("--drp", type=executable, default="drp")
    a = p.parse_args()
    save(a.work / "gains.json", sweep(a.encoder, a.trace, a.forge, a.drp, a.work.resolve()))
