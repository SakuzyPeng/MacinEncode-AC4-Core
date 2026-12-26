"""M9-6、M9-7。完整节目跨平台试编、双封装、独立 LFE、逐列高频及跨帧历史。"""

import argparse
from concurrent.futures import ThreadPoolExecutor
from dataclasses import replace
from pathlib import Path
from tempfile import TemporaryDirectory

import numpy as np
from audit import Spec, minimum, packets, save
from audit import pcm as extract_pcm
from layouts import LENGTH, STEADY, tones
from materials import RATE, Voice, materialize
from measure import Tools, encode_both, markers, run_scene
from readback import FILL
from reference import grid_position


def snr(source, decoded):
    return float(10 * np.log10(np.sum(np.square(source)) / np.sum(np.square(source - decoded))))


def target_band(signal):
    fft = np.fft.rfft(signal[..., STEADY], axis=-1)
    hz = np.fft.rfftfreq(signal[..., STEADY].shape[-1], 1 / RATE)
    return np.sum(abs(fft[:, (hz >= 22125) & (hz < 23250)]) ** 2, axis=-1)


def high(n):
    # 给不同列不同的包络。所选目标带恰含三个 QMF 子带，复制源放在子带 38。
    t = np.arange(LENGTH) / RATE
    return [
        Voice(
            0.015 * np.sin(2 * np.pi * 14437.5 * t)
            + 0.004 * 2 ** ((q % 4) * 0.5) * np.sin(2 * np.pi * 22687.5 * t),
            grid_position(n, q),
        )
        for q in range(n)
    ]


def band_input(n, case):
    if case == "high":
        return high(n)
    # 在有宽带源、无复制源两个极端对照，源和目标无相干关系。
    rng = np.random.default_rng(902401 + n)
    hz = np.fft.rfftfreq(LENGTH, 1 / RATE)

    def noise(lo, hi):
        f = np.fft.rfft(rng.standard_normal(LENGTH))
        f[(hz < lo) | (hz > hi)] = 0
        signal = np.fft.irfft(f)
        return signal / np.std(signal)

    result = []
    for q in range(n):
        signal = 0.004 * noise(22200, 23190)
        if case == "broad":
            signal += 0.012 * noise(13950, 14940)
        result.append(Voice(signal, grid_position(n, q)))
    return result


def old_interpolation(probe, folder, n):
    """仅翻转每个 I 帧的 aspx_interpolation 位，原样保留 ASF、矩阵与高频包络。"""
    raw = FILL.raw_packets((folder / "mac" / "scene.ac4").read_bytes())
    frames = packets(probe, raw, list(range(len(raw))))
    changed = []
    for packet, trace in zip(raw, frames, strict=True):
        offset, value = trace.one("aspx_interpolation")
        assert value == 0
        body = bytearray(packet)
        body[offset // 8] |= 128 >> (offset % 8)
        changed.append(bytes(body))
    prefix = folder / "alternate"
    control = packets(probe, changed, prefix=prefix)
    assert all(t.one("aspx_interpolation")[1] == 1 for t in control)
    return extract_pcm(prefix, n, len(raw), "objects")[:, 3361 : 3361 + LENGTH]


HIGH = ("high", "broad", "missing")


def shared(n):
    # 相同位置与跨层跳变、一个局部静音对象和一个整段增益静音对象。
    voices = tones(n, amp=0.018)
    t = np.arange(LENGTH) / RATE
    position = voices[2].position
    extra = 0.012 * np.sin(2 * np.pi * 1687.5 * t)
    extra[:8192] = 0
    voices.extend(
        [
            Voice(extra, position, ((12321, voices[5].position),)),
            Voice(0.012 * np.sin(2 * np.pi * 2100 * t), position),
            Voice(0.017 * np.sin(2 * np.pi * 4400 * t), position, gain="-inf"),
        ]
    )
    return voices


def measure(tools, work, n, case, aspx, lfe, playback):
    mode = "aspx" if aspx else "simple"
    low = 0.1 * np.sin(2 * np.pi * 100 * np.arange(LENGTH) / RATE) if lfe else None
    amp = 0.012
    data = band_input(n, case) if case in HIGH else tones(n, amp=amp) if case == "fixed" else shared(n)
    spec = Spec(n, len(data), minimum(n, len(data)), lfe, mode)
    options = []
    if case in ("broad", "missing"):
        spec = replace(spec, rate=1500)
    if case != "fixed" and case not in HIGH:
        spec = replace(spec, rate=768, bands=7, linked=True)
        options = [
            "--sparse",
            "--absent",
            "--time-diff",
            "--oamd-reuse",
            "--iframe-interval",
            "6",
            "--refine-with-fill",
        ]
        if case == "reduce":
            options += ["--reduce-bands", "--two-points"]
        elif case == "wet":
            options += ["--coarse", "--decorrelators", "2", "--smoothing", "3", "--two-points"]
            spec = replace(spec, options=("q",))
    with TemporaryDirectory(dir=work) as tmp:
        row, (core, objects), frames = run_scene(
            tools, Path(tmp), data, spec, options, low, playback=playback
        )
        if case in HIGH and not lfe:
            alternative = old_interpolation(tools.probe, Path(tmp), n)
    row["level"] = spec.level
    if lfe:
        assert np.array_equal(core[0], objects[0])
        row["lfe_snr"] = snr(low, core[0])
        assert row["lfe_snr"] > 20
        core, objects = core[1:], objects[1:]
    if case == "fixed":
        for name, pcm in [("core", core), ("objects", objects)]:
            result = markers(pcm[:, STEADY], np.arange(1, n + 1) * 750, amp)
            row[name] = result
    elif case in HIGH:
        target = target_band(np.stack([v.signal for v in data]))
        if not lfe:
            row["per_subband_control_db"] = (10 * np.log10(target_band(alternative) / target)).tolist()
        for name, pcm in [("core", core), ("objects", objects)]:
            error = 10 * np.log10(target_band(pcm) / target)
            assert np.isfinite(error).all() and np.max(abs(error)) <= 1.505
            row[name + "_target_db"] = error.tolist()
    else:
        assert row["entries"] == [0, 1, 6, 12]
        assert any(not all(f.dry.present) for f in frames)
        row["absent"] = sum(f.dry.present.count(False) for f in frames)
        row["temporal"] = sum(sum(f.dry.counts[2]) for f in frames)
        row["reduced"] = sum(sum(b < spec.bands for b in f.dry.bands) for f in frames)
        row["reuse"] = sum(not f.umx.blocks for f in frames)
        assert row["reuse"] > 0 and row["temporal"] > 0
        assert (case == "wet") == bool(row["wet_bits"])
        assert (case == "reduce") == bool(row["reduced"])
        assert not objects[-1].any()
        assert objects[n, 12000:].any()
    return row, core, objects


def main():
    p = argparse.ArgumentParser(description=__doc__)
    for name in ["encoder", "linux", "probe", "cold", "work", "output"]:
        p.add_argument(name, type=lambda x: Path(x).resolve())
    p.add_argument("--jobs", type=int, default=4)
    p.add_argument("--skip-playback", action="store_true")
    a = p.parse_args()
    tools = Tools(a.encoder, a.linux, a.probe, a.cold)

    def run(args):
        n, case, aspx = args
        key = f"{n}-{case}-{'aspx' if aspx else 'simple'}"
        rows = {}
        plain = None
        for lfe in (False, True):
            try:
                row, core, objects = measure(tools, a.work, n, case, aspx, lfe, not a.skip_playback)
                if not lfe:
                    plain = core, objects
                elif case in ("fixed", "high"):
                    assert all(np.array_equal(x, y) for x, y in zip(plain, (core, objects), strict=True))
                    row["fullband_pcm_same"] = True
                rows[key + ("-lfe" if lfe else "")] = row
            except Exception as exc:
                raise RuntimeError((key, lfe)) from exc
        return rows

    jobs = [
        (n, c, m)
        for n in (7, 9, 11)
        for c in ("fixed", *HIGH, "linked", "reduce", "wet")
        for m in (False, True)
        if c not in HIGH or m
    ]
    with ThreadPoolExecutor(a.jobs) as pool:
        result = {k: v for rows in pool.map(run, jobs) for k, v in rows.items()}
    with TemporaryDirectory(dir=a.work) as td:
        root = Path(td)
        s = materialize(root / "in", band_input(7, "missing"))
        error, files = encode_both(tools, s, root, ["--core-channels", "7", "--bands", "23", "--aspx"])
        assert files is None and "frame 0: substreams total 11466 bytes" in error
    save(a.output, {"accepted": result, "rejected": {"7-missing-fixed": error}})


if __name__ == "__main__":
    main()
