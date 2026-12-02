"""用持续有声的同一核心，比较缺席对象和显式全零 dry 在不同插值时序的输出。"""

import argparse
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory

import numpy as np
import soundfile as sf

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "m7-2-acceptance-26df4ba"))
from matrix import Case, MODES
from access import books, sha, trace
from report import write_record
from side import read_frame
from verify import FILL, FIXES, media, mux

DROP = 10
SAMPLES = 48000


def base(mode, encoder, seek, tmp):
    case = Case("shared", mode, bands=1, time=False, reuse=False)
    t = np.arange(SAMPLES) / 48000
    for label, frequency in (("left", 750), ("right", 2250)):
        sf.write(tmp / (label + ".wav"), 0.125 * np.sin(2 * np.pi * frequency * t),
                 48000, subtype="PCM_16")
    scene = tmp / "scene.txt"
    scene.write_text("object left.wav\nposition -1 1 0\nobject right.wav\nposition 1 1 0\n")
    out = tmp / "base"
    out.mkdir()
    subprocess.run([encoder, MODES[mode], "--bands", "1", "--iframe-interval", "24",
                    scene, out, "160"], check=True, capture_output=True)
    raw, entries = FIXES.packets(media(out))
    assert entries == [0, 1, 24]
    state = {}
    frames = [read_frame(packet, fields, k, case, state, k in entries)
              for k, (packet, fields) in enumerate(zip(raw, trace(seek, raw, entries, case), strict=True))]
    return case, frames, entries


def parameters(target, absent, start, length):
    # TS103190-2:v1.3.1:6.2.5.2、6.2.5.3。一带、频率差分，每个活动行只有 F0。
    (f0, _), _ = books()
    rows = [[target, 50, 50, 50, 50], [50, 60, 50, 50, 50]]
    header = "000" + ("01" if absent else "11") + f"01{start:05b}{length-1:06b}"
    sent = rows[1:] if absent else rows
    return header + "11100" * len(sent) + "1" + "".join(f0[index] for row in sent for index in row)


def decode(raw, case, entries, args, tmp, name):
    files = mux(raw, args.pack, case, tmp, name)
    assert FIXES.packets(files) == (raw, entries)
    FILL.iclforge(raw, tmp, 2)
    objects = np.fromfile(tmp / "icl.ess", "<f4").reshape(len(raw), 2, 2048)
    pcm = {"forge_target": objects[:, 0, :].flatten(), "forge_other": objects[:, 1, :].flatten()}
    for mode in ("core", "objects"):
        pcm["drp_" + mode] = FIXES.drp_pcm(files[".ac4"], tmp, mode)
    assert np.any(pcm["forge_target"][6*2048:8*2048]) and np.any(pcm["forge_other"][6*2048:8*2048])
    return pcm, sha(files[".ac4"].read_bytes())


def differences(a, b):
    assert a.shape == b.shape
    changed = (a != b).reshape(len(a), -1).any(axis=1)
    indices = np.flatnonzero(changed)
    return dict(samples=int(changed.sum()), first=int(indices[0]) if len(indices) else None,
                last=int(indices[-1]) if len(indices) else None,
                max_abs=float(np.abs(a.astype(float) - b).max()))


def trial(mode, base_frames, history, start, length, gap, args, tmp):
    case, frames, entries = base_frames
    rows = {}
    for variant in ("zero", "absent", "late-return"):
        raw = []
        for k, frame in enumerate(frames):
            value, point = 60, (0, 1)
            if k == DROP - 1 and history != "active":
                value = 50
                if history == "ramping":
                    point = (31, 64)
            off = DROP <= k < DROP + gap
            if off or k == DROP + gap:
                point = (start, length)
            if off or (k == DROP + gap and variant == "late-return"):
                value = 50
            bits = parameters(value, off and variant == "absent", *point)
            raw.append(frame.with_parameters(frame.dmx, bits, frame.umx))
        rows[variant] = decode(raw, case, entries, args, tmp, variant)
    ref = rows["zero"][0]
    comparisons = {name: differences(samples, rows["absent"][0][name]) for name, samples in ref.items()}
    witness = {name: differences(ref[name], rows["late-return"][0][name]) for name in ("forge_target", "drp_objects")}
    assert all(v["samples"] > 0 for v in witness.values()), (mode, history, start, length)
    assert all(v["samples"] == 0 for v in comparisons.values()), (mode, history, start, length, gap, comparisons)
    return dict(ac41_sha256={k: v[1] for k, v in rows.items()}, absent_vs_zero=comparisons,
                late_return_vs_zero=witness, zero_pcm_sha256={name: sha(pcm.tobytes()) for name, pcm in ref.items()})


def main():
    p = argparse.ArgumentParser(description=__doc__)
    for name in ("work", "encoder", "seek", "forge", "pack"):
        p.add_argument(name, type=lambda s: Path(s).resolve())
    args = p.parse_args()
    args.work.mkdir(parents=True, exist_ok=True)
    FILL.FORGE = args.forge
    report = {}
    for mode in MODES:
        with TemporaryDirectory(dir=args.work) as wd:
            tmp = Path(wd)
            frames = base(mode, args.encoder, args.seek, tmp)
            observed = []
            for start, length, gap in [(0, 1, 1), (7, 4, 3), (31, 1, 1), (0, 32, 1), (31, 64, 3)]:
                for history in ("settled", "active", "ramping"):
                    key = f"{mode}-{history}-start{start}-len{length}-gap{gap}"
                    report[key] = trial(mode, frames, history, start, length, gap, args, tmp)
                    observed.append(report[key]["zero_pcm_sha256"])
            # 时序和前值确实改变了被测波形；另一对象与下混核心保持相同。
            for name in ("forge_target", "drp_objects"):
                assert len({row[name] for row in observed}) == len(observed), (mode, name)
            for name in ("forge_other", "drp_core"):
                assert len({row[name] for row in observed}) == 1, (mode, name)
    write_record(args.work / "absence.json", report)


if __name__ == "__main__":
    main()
