#!/usr/bin/env python3
"""用 Dolby Reference Player 复测 M3 的锚点、同带强弱对象与固定增益诊断。需要 NumPy 和 SoundFile。"""

import argparse
import hashlib
import json
from pathlib import Path
import re
import subprocess
from tempfile import TemporaryDirectory

import numpy as np
import soundfile as sf

from check_ajoc_dry_quantization import REGULARIZATION, THRESHOLD_DB, marker_reference
from check_m2_short_timing import DRP_OPTIONS, executable

RATE = 48000
LEFT, RIGHT, CENTRE, LS, RS = [(-1, 1, 0), (1, 1, 0), (0, 1, 0), (-1, 0, 0), (1, 0, 0)]


def encode(directory, encoder, name, length, objects):
    lines = []
    time = np.arange(length) / RATE
    for index, (position, gain_db, hz, peak, waveform) in enumerate(objects):
        wav = directory / f"{name}-{index}.wav"
        phase = 2 * np.pi * hz * time
        signal = np.cos(phase) if waveform == "cos" else np.sin(phase)
        sf.write(wav, np.rint(peak * signal).astype(np.int16), RATE, subtype="PCM_16")
        lines.extend([f"object {wav.name}", "position %s %s %s" % position, f"gain {gain_db}"])
    scene = directory / f"{name}.txt"
    scene.write_text("\n".join(lines) + "\n", encoding="utf-8")
    run = subprocess.run([encoder, scene, directory, "160"], capture_output=True, text=True, check=True)
    hashes = {ext: hashlib.sha256(scene.with_suffix(ext).read_bytes()).hexdigest() for ext in [".ac4", ".mp4"]}
    return scene, hashes, run.stderr.strip()


def render(player, media, core=False):
    with TemporaryDirectory(dir=media.parent) as scratch:
        wav = Path(scratch) / "output.wav"
        args = [
            player, *DRP_OPTIONS,
            "--ac4dec-ajoc-core-enabled", str(core).lower(),
            "--ac4dec-out-cplx-level", "5.1" if core else "objects",
            "--audio-out-file", wav, media,
        ]
        process = subprocess.run(
            args, cwd=scratch, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
            text=True, timeout=60, check=True,
        )
        crc_ok = re.search(r"CRC errors\s*:\s*No\b", process.stdout)
        if not crc_ok or "EoS detected" not in process.stdout or "[ERROR]" in process.stdout:
            raise RuntimeError(f"{media.name} 解码异常\n{process.stdout}")
        audio, rate = sf.read(wav, dtype="int16", always_2d=True)
        if rate != RATE or audio.shape[1] != 6 or sf.info(wav).subtype != "PCM_16":
            raise ValueError(f"{media.name} 的输出格式异常")
        return audio


def markers(audio, start, stop, frequencies):
    window = audio[start:stop]
    if len(window) != stop - start:
        raise ValueError("解码输出未覆盖稳态测量窗口")
    basis = np.exp(-2j * np.pi / RATE * np.outer(frequencies, np.arange(len(window))))
    return np.abs(basis @ window) * (2 / len(window))


def db(amplitude, reference):
    return 20 * np.log10(np.maximum(amplitude, 1e-15) / reference)


def verify(directory, encoder, player):
    report = {}
    hz = [750, 2250, 4500, 7500, 12000]
    channels = [0, 1, 2, 4, 5]
    anchors = [(position, 0, f, 4096, "sin") for position, f in zip([LEFT, RIGHT, CENTRE, LS, RS], hz)]
    scene, hashes, warning = encode(directory, encoder, "anchors", RATE, anchors)
    if warning:
        raise ValueError(warning)
    report["anchors"] = {"sha256": hashes}
    for ext, core in [(".ac4", False), (".mp4", False), (".ac4", True)]:
        pcm = render(player, scene.with_suffix(ext), core)
        amplitudes = markers(pcm, 24000, 32192, hz)
        target = amplitudes[np.arange(len(channels)), channels]
        error = db(target, 4096)
        amplitudes[np.arange(len(channels)), channels] = 0
        leakage = db(amplitudes.max(axis=1), target)
        if max(abs(error)) > THRESHOLD_DB or max(leakage) > -60:
            raise ValueError(f"锚点 {ext} core={core} 电平偏差 {error} dB，串音 {leakage} dB")
        report["anchors"]["core" if core else ext] = {
            "target_db": error.round(5).tolist(),
            "worst_leakage_db": round(float(max(leakage)), 5),
        }

    for name, left, right, waveform in [("weak", 4500, 4500, "cos"), ("weak-split", 11812.5, 12562.5, "sin")]:
        objects = [(LEFT, 0, left, 16000, "sin"), (RIGHT, 0, right, 80, waveform)]
        scene, hashes, warning = encode(directory, encoder, name, 2 * RATE, objects)
        if warning:
            raise ValueError(warning)
        entry = report[name] = {"sha256": hashes}
        for mode in ["objects", "core"]:
            pcm = render(player, scene.with_suffix(".ac4"), mode == "core")
            peaks = markers(pcm, 32768, 65536, [left, right])[[0, 1], [0, 1]]
            if max(abs(db(peaks, [16000, 80]))) > THRESHOLD_DB:
                raise ValueError(f"{name} {mode} 左右标记幅度 {peaks}，目标为 16000 和 80")
            entry[mode + "_pcm16"] = peaks.round(5).tolist()

    for gain_db in [0, 6, 12, -20]:
        gain = 10 ** (gain_db / 20)
        objects = [(CENTRE, gain_db, 4500, 1200 / gain, "sin")]
        scene, hashes, warning = encode(directory, encoder, f"gain{gain_db}", RATE, objects)
        _, predicted = marker_reference([0, 0, 1, 0, 0], gain, REGULARIZATION)
        peak = markers(render(player, scene.with_suffix(".ac4")), 16384, 32768, [4500])[0, 2]
        measured = float(db(peak, 1200))
        if abs(measured - predicted) > THRESHOLD_DB:
            raise ValueError(f"{scene.stem} 实测 {measured:.4f} dB，预计 {predicted:.4f} dB")
        if abs(predicted) > THRESHOLD_DB:
            object_gain = f"object 0 at gain {gain_db:+d} dB, first frame 0"
            if len(warning.splitlines()) != 1 or object_gain not in warning or f"{predicted:+.3f} dB" not in warning:
                raise ValueError(f"{scene.stem} 缺少对应的电平诊断：{warning}")
        elif warning:
            raise ValueError(warning)
        report[scene.stem] = {
            "sha256": hashes,
            "predicted_db": round(predicted, 5),
            "drp_db": round(measured, 5),
            "diagnostic": warning,
        }
    return report


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--encoder", required=True, type=executable)
    parser.add_argument("--drp", type=executable, default="drp")
    parser.add_argument("--keep", type=Path, help="新建此目录并保留场景与两种封装")
    args = parser.parse_args()
    if args.keep is None:
        with TemporaryDirectory() as temp:
            report = verify(Path(temp), args.encoder, args.drp)
    else:
        directory = args.keep.resolve()
        directory.mkdir(parents=True, exist_ok=False)
        report = verify(directory, args.encoder, args.drp)
    print(json.dumps(report, indent=2, ensure_ascii=False))


if __name__ == "__main__":
    main()
