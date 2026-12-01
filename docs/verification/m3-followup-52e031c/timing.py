"""把静态 M3 的参数分析窗与解码插值分开测量。分析窗从原始 PCM 重算，插值用固定核心的门控脉冲。"""
import argparse
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory

import numpy as np
import soundfile as sf

from wire import band_map, dense_bits, forge, parse, render, save, sha, sync_file, track
from common import DELAY, FORGE_DELAY, HOP
from check_ajoc_dry_quantization import LEVELS, REGULARIZATION
from check_m2_short_timing import executable
from check_m4_aspx import reference_tables


def scene(encoder, tmp, name, sources, header=""):
    lines = [header] if header else []
    for i, (pcm, metadata) in enumerate(sources):
        wav = tmp / f"{name}-{i}.wav"
        sf.write(wav, pcm, 48000, subtype="PCM_16")
        lines.extend([f"object {wav.name}", *metadata])
    path = tmp / f"{name}.txt"
    path.write_text("\n".join(lines) + "\n")
    subprocess.run([encoder, path, tmp, "136"], capture_output=True, check=True)
    return path


def gated_impulse(window, sample, slot, length, at_hit):
    # TS103190-1:v1.4.1:5.7.3.2 和 5.7.5 的分析/合成。只需求峰位的一个样本。
    # 已标定的静态 SIMPLE 路径在矩阵前保留六个时隙；DRP 的核心通带在本探针中取 48 个子带。
    aligned = sample + HOP + 352
    peak = aligned + 6 * 64 + 577
    change = 13 * 32 + slot  # 编码帧 12 的控制延迟一帧
    sub = np.arange(48) + 0.5
    synthesis = np.exp(1j * np.pi / 128 * np.outer(2 * np.arange(128) - 255, sub))
    mem = np.zeros(1280)
    for t in range(peak // 64 - 9, peak // 64 + 1):
        tap = 64 * (t - 6 + 1) - 1 - aligned
        gain = 1.0 if length == 0 else np.clip((t - change + int(at_hit)) / length, 0, 1)
        q = np.zeros(48, complex)
        if 0 <= tap < 640:
            q = gain * window[tap] * np.exp(1j * np.pi / 128 * sub * (2 * (tap % 128) - 1))
        mem = np.r_[(synthesis @ q).real / 64, mem[:-128]]
    groups = mem.reshape(5, 256)
    taps = np.column_stack((groups[:, :64], groups[:, 192:])).ravel()
    return ((taps * window).reshape(10, 64).sum(axis=0))[peak % 64]


def interpolation(encoder, trace, probe, drp, tmp, window):
    result = []
    for p, slot, ramps in [(23552, 0, (1,)), (23744, 0, (1,)), (24000, 7, (1, 4)), (24128, 7, (1, 4))]:
        pcm = np.zeros(48000, dtype=np.int16)
        pcm[p] = 16384
        path = scene(encoder, tmp, f"impulse-{p}", [(pcm, ["position 0 1 0"])])
        _, frames, _ = track(trace, path)
        for length in (0, *ramps):
            packets, curves = [], []
            for k, f in enumerate(frames):
                indices = np.full_like(f.indices, 50)
                if length == 0 or k >= 12:
                    indices[0, 2] = 60
                start, ramp = (slot, length) if length and k == 12 else (0, 1)
                dry = dense_bits(indices, start, ramp)
                packets.append(f.assemble(dry=dry))
                curves.append(dry)
            for ref, check, curve in zip(frames, parse(trace, packets, allow_timing_probe=True), curves, strict=True):
                assert (ref.core, ref.after_dry, check.dry) == (check.core, check.after_dry, curve)
            file = tmp / f"gate-{p}-{length}.ac4"
            digest = sync_file(file, packets)
            drp_c = render(drp, file)[:, 2]
            obj = forge(probe, tmp, packets, 1)[0][:, 0].astype(float)
            levels = np.array([drp_c[p + DELAY], obj[p + FORGE_DELAY]])
            if not length:
                assert np.argmax(np.abs(drp_c.astype(float))) == p + DELAY
                assert np.argmax(np.abs(obj)) == p + FORGE_DELAY
                baseline, baseline_hash = levels, digest
                continue
            observed = levels / baseline
            model = np.array([gated_impulse(window, p, slot, length, hit) for hit in (True, False)])
            model /= gated_impulse(window, p, slot, 0, True)
            assert np.all(abs(observed - model) < 0.002), (p, slot, length, observed, model)
            result.append(dict(sample=p, slot=slot, ramp=length, baseline_sha256=baseline_hash, gate_sha256=digest,
                               drp=round(observed[0], 7), forge=round(observed[1], 7),
                               hit=round(model[0], 7), next_slot=round(model[1], 7)))
    return result


def estimate(frame_pcm, bands):
    # 一对象，L/R 两个独占列。换位的窗内也按 ADR-0008 的两组正则化比较量化后的误差。
    row = np.full((5, 23), 50)
    for band in range(23):
        x = frame_pcm[:, bands == band, :].reshape(-1, 2)
        s = x.sum(axis=1)
        xx = (x.conj().T @ x).real
        sx = (s.conj() @ x).real
        trace, power = np.trace(xx), np.vdot(s, s).real
        if trace == 0 or power == 0:
            continue
        scaled, target = xx / trace, sx / trace
        candidates = []
        for load in (REGULARIZATION, REGULARIZATION * max(np.dot(sx, sx) / (trace * power), 1e-10)):
            c = np.linalg.solve(scaled + load * np.eye(2), target)
            candidates.append(np.argmin(abs(c[:, None] - LEVELS), axis=1))
        candidates.append(np.array([50, 50]))

        def error(q):
            c = np.asarray(LEVELS)[q]
            return c @ scaled @ c - 2 * (c @ target)

        row[:2, band] = min(candidates, key=error)
    return row


def window_indices(core, count, shift, window):
    mod = np.exp(1j * np.pi / 128 * np.outer(2 * np.arange(128) - 1, np.arange(64) + 0.5))
    # 直接按伪代码 65 取每隙的 640 个历史采样，时间轴越界处补零。
    end = np.arange(1, 32 * count + 1) * 64 - 736 + shift
    taps = end[:, None] - 1 - np.arange(640)
    history = core[taps.clip(0, len(core) - 1)] * ((0 <= taps) & (taps < len(core)))[:, :, None]
    folded = (history * window[None, :, None]).reshape(-1, 5, 128, 2).sum(axis=1)
    subbands = (folded.transpose(0, 2, 1) @ mod).transpose(0, 2, 1)
    return np.array([estimate(frame, band_map()) for frame in subbands.reshape(count, 32, 64, 2)])


def parameter_window(encoder, trace, tmp, window):
    boundaries = [3 * HOP - 736, 8 * HOP - 736]
    changes = [boundaries[0] - 32, boundaries[1] + 32]
    x = np.zeros(12 * HOP, dtype=np.int16)
    rng = np.random.Generator(np.random.PCG64(7312))
    for at in changes:
        x[at - 64:at + 64] = rng.integers(-4096, 4097, size=128, dtype=np.int16)
    right = (changes[0] <= np.arange(len(x))) & (np.arange(len(x)) < changes[1])
    core = np.column_stack((x * ~right, x * right)).astype(float)
    path = scene(encoder, tmp, "window", [(x, ["position -1 1 0", f"event {changes[0]} 0 position 1 1 0",
                                              f"event {changes[1]} 0 position -1 1 0"])])
    _, frames, _ = track(trace, path)
    read = np.array([f.indices[0] for f in frames])
    mismatch = {}
    for delta in (0, -384, -64, 64, 384):
        mask = window_indices(core, len(frames), delta, window) != read
        mismatch[delta] = dict(indices=int(mask.sum()), frames=np.flatnonzero(mask.any(axis=(1, 2))).tolist())
        assert bool(mask.any()) == bool(delta), (delta, mismatch)
    return dict(frames=len(frames), position_changes=changes, ac41_sha256=sha(path.with_suffix(".ac4").read_bytes()),
                compared_indices=read.size, mismatches=mismatch)


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("work", type=Path)
    for tool in ("encoder", "trace", "forge"):
        p.add_argument(tool, type=executable)
    p.add_argument("--drp", type=executable, default="drp")
    a = p.parse_args()
    win, _ = reference_tables()
    with TemporaryDirectory(dir=a.work) as scratch:
        tmp = Path(scratch).resolve()
        save(a.work / "timing.json", dict(parameter_window=parameter_window(a.encoder, a.trace, tmp, win),
             interpolation=interpolation(a.encoder, a.trace, a.forge, a.drp, tmp, win)))
