"""用同一份中置核心与 dry 渲染各位置的 OAMD，对照静态下混和完整解码的声道分配。"""
import argparse
from pathlib import Path
from tempfile import TemporaryDirectory

import numpy as np

from wire import band_map, forge, parse, render, save, sync_file, track
from check_ajoc_dry_quantization import REGULARIZATION, gains, marker_reference
from check_m2_short_timing import executable
from check_m3_levels import CENTRE, RATE, db, encode, markers

WINDOW = (16384, 32768)
HZ = 4500


def speaker_markers(pcm):
    return markers(pcm, *WINDOW, [HZ])[0, [0, 1, 2, 4, 5]]


def unit(x):
    return x / np.linalg.norm(x)


def verify(encoder, trace, probe, drp, tmp):
    peak = 4096
    band = band_map()[int(HZ // 375)]
    def source(pos):
        return [(pos, 0, HZ, peak, "sin")]

    centre, _, _ = encode(tmp, encoder, "centre", RATE, source(CENTRE))
    _, base, _ = track(trace, centre)
    rows = []
    for x, y, z in [(0, 0, 0), (8, 0, 0), (3, 14, 0), (59, 25, 0), (25, 31, 0), (31, 62, 0),
                    (3, 14, 15), (59, 25, -15)]:
        pos = ((x - 31) / 31, (31 - y) / 31, z / 15)
        scene, hashes, warning = encode(tmp, encoder, f"p{x}-{y}-{z}", RATE, source(pos))
        raw, frames, _ = track(trace, scene)
        pan = np.array(gains(x / 62, y / 62))
        indices, predicted_db = marker_reference(pan, 1, REGULARIZATION)
        assert not warning and all(f.indices[0, :, band].tolist() == indices for f in frames[5:16])
        fixed = [f.assemble(core=c.core, dry=c.dry) for f, c in zip(frames, base, strict=True)]
        control = tmp / "fixed-centre-core.ac4"
        control_hash = sync_file(control, fixed)
        for f, c, chk in zip(frames, base, parse(trace, fixed), strict=True):
            assert (chk.core, chk.dry, chk.after_dry, chk.metadata, chk.presentation) == (
                c.core, c.dry, f.after_dry, f.metadata, f.presentation)
        full = speaker_markers(render(drp, scene.with_suffix(".ac4")))
        core = speaker_markers(render(drp, scene.with_suffix(".ac4"), True))
        ref = speaker_markers(render(drp, control))
        essence, mix, _, positions = forge(probe, tmp, raw, 1)
        fixed_mix = forge(probe, tmp, fixed, 1)[1]
        forge_pan = unit(speaker_markers(mix))
        assert positions and np.allclose(np.array(positions)[:, 3:].astype(float), [x / 62, y / 62, z / 15])
        body_db = db(markers(essence.astype(float) * 32768, *WINDOW, [HZ])[0, 0], peak)
        rows.append(dict(position=[x, y, z], hashes=hashes, control_sha256=control_hash, indices=indices,
                         predicted_body_db=round(predicted_db, 5), forge_body_db=round(body_db, 5),
                         pan=pan.round(6).tolist(), core=unit(core).round(6).tolist(),
                         full=unit(full).round(6).tolist(), fixed_core_full=unit(ref).round(6).tolist(),
                         forge_mix=forge_pan.round(6).tolist(),
                         forge_vs_control_max=float(np.max(abs(forge_pan - unit(speaker_markers(fixed_mix)))).round(8)),
                         core_vs_pan_max=float(np.max(abs(unit(core) - pan)).round(6)),
                         full_vs_core_max=float(np.max(abs(unit(full) - unit(core))).round(6)),
                         full_vs_control_max=float(np.max(abs(unit(full) - unit(ref))).round(6))))
    return rows


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("work", type=Path)
    for tool in ("encoder", "trace", "forge"):
        p.add_argument(tool, type=executable)
    p.add_argument("--drp", type=executable, default="drp")
    a = p.parse_args()
    with TemporaryDirectory(dir=a.work) as tmp:
        save(a.work / "spatial.json", verify(a.encoder, a.trace, a.forge, a.drp, Path(tmp).resolve()))
