#!/usr/bin/env python3
"""用 Dolby Reference Player 复测 A-JOC 的锚点、同带强弱对象与固定增益诊断。需要 NumPy 和 SoundFile。"""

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
from check_object_short_timing import DRP_OPTIONS, executable

RATE = 48000
LEFT, RIGHT, CENTRE, LS, RS = [(-1, 1, 0), (1, 1, 0), (0, 1, 0), (-1, 0, 0), (1, 0, 0)]


def encode(directory, encoder, name, length, objects, scale_factor=160):
    lines = []
    time = np.arange(length) / RATE
    for index, (position, gain_db, hz, peak, waveform) in enumerate(objects):
        wav = directory / f"{name}-{index}.wav"
        phase = 2 * np.pi * hz * time
        degrees = {"sin": 0, "cos": 90}.get(waveform, waveform)
        signal = np.cos(phase) if degrees == 90 else np.sin(phase + np.deg2rad(degrees))
        sf.write(wav, np.rint(peak * signal).astype(np.int16), RATE, subtype="PCM_16")
        lines.extend([f"object {wav.name}", "position %s %s %s" % position, f"gain {gain_db}"])
    scene = directory / f"{name}.txt"
    scene.write_text("\n".join(lines) + "\n", encoding="utf-8")
    run = subprocess.run([encoder, "ajoc", scene, directory, str(scale_factor)], capture_output=True, text=True, check=True)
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


def check_dry_recovery(directory, encoder, player):
    """对照弱对象单编的 DRP 输出。独占 L/C 时比较逐样本波形，共用环绕时比较 Ls−Rs。"""
    front = (8 / 31 - 1, 1, 0)
    rear = (25 / 31 - 1, 0, 0)
    cases = [
        ("panned-0", front, RIGHT, 16687.5, 16687.5, 0, 160),
        ("panned-45", front, RIGHT, 16687.5, 16687.5, 45, 160),
        ("panned-90", front, RIGHT, 16687.5, 16687.5, 90, 160),
        ("panned-detuned", front, RIGHT, 4500, 4500.5, 0, 160),
        ("shared-surround", rear, (0, 0, 0), 7312.5, 7312.5, 90, 160),
        ("shared-surround-136", rear, (0, 0, 0), 7312.5, 7312.5, 90, 136),
    ]
    report = {}
    for name, weak_position, loud_position, weak_hz, loud_hz, phase, scale_factor in cases:
        objects = [(weak_position, 0, weak_hz, 80, phase), (loud_position, 0, loud_hz, 16000, 0)]
        length = 3 * RATE if name == "panned-detuned" else RATE
        start = 16384
        stop = 126976 if name == "panned-detuned" else 32768
        windows = []
        entry = report[name] = {"scale_factor_ceiling": scale_factor}
        for mode, sources in [("solo", objects[:1]), ("pair", objects)]:
            scene, hashes, warning = encode(directory, encoder, f"{name}-{mode}", length, sources, scale_factor)
            if warning:
                raise ValueError(warning)
            pcm = render(player, scene.with_suffix(".ac4"))
            if len(pcm) < stop:
                raise ValueError(f"{scene.stem} 未覆盖稳态窗口")
            windows.append(pcm[start:stop].astype(np.float64))
            entry[mode + "_sha256"] = hashes
        solo, pair = windows
        if weak_position == rear:
            # 强对象在后排正中，Ls−Rs 抵消它的渲染贡献。两条码流使用相同的弱对象位置。
            reference = solo[:, 4] - solo[:, 5]
            recovered = pair[:, 4] - pair[:, 5]
            muted_rms = float(np.sqrt(np.mean(reference ** 2)))
            error_rms = float(np.sqrt(np.mean((recovered - reference) ** 2)))
            if not error_rms < muted_rms:
                raise ValueError(f"{name} 的差分 RMS 误差 {error_rms:.3f}，静音误差 {muted_rms:.3f}")
            entry.update(error_rms=error_rms, muted_rms=muted_rms)
        else:
            # 强对象只在 R。允许 DRP 的 PCM16 输出相差一个最低有效位。
            reference = solo[:, [0, 2]]
            error = float(np.abs(pair[:, [0, 2]] - reference).max())
            if not np.any(reference) or error > 1:
                raise ValueError(f"{name} 的 L/C 单独编码对照异常，最大采样差 {error}")
            entry["max_sample_error_pcm16"] = error
    if report["shared-surround-136"]["error_rms"] >= report["shared-surround"]["error_rms"]:
        raise ValueError("较细的核心量化未降低共享环绕用例的重建误差")
    return report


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
    report["dry_recovery"] = check_dry_recovery(directory, encoder, player)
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
