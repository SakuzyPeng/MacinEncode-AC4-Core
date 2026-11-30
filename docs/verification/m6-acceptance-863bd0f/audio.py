"""DRP 与 ICLForge 逐流解码、带 LFE 的节目窗口比较，以及 noise5 各档的全带声道测量。"""

import argparse
from concurrent.futures import ThreadPoolExecutor
from functools import cache
import re
import subprocess
from pathlib import Path
from tempfile import TemporaryDirectory

import numpy as np
import soundfile as sf

from replay import cases, save, sha
from structure import CROP, FILL, fixed_source


FRAME = 2048
CENTERS = 1000 * 10 ** (np.arange(-17, 14) / 10)
SPEAKERS = (("L", 0), ("R", 1), ("C", 2), ("Ls", 4), ("Rs", 5))


def render(path, tmp, mode, expected_samples):
    pcm, status = FILL.drp_pcm(path, tmp, "ajoc", mode)
    assert status["exit_code"] == 0 and status["eos"] and status["crc_report_no"]
    assert not status["error_lines"] and pcm.shape == (expected_samples, 6), (path, mode, pcm.shape, status)
    return pcm


def forge(raws, tmp, objects, lfe_samples=0):
    result = FILL.iclforge(raws, tmp, objects)
    assert result["frames"] == len(raws) and result["objects_each_frame"] == objects
    low = None
    if lfe_samples:
        frames = np.fromfile(tmp / "icl.ess", dtype="<f4").reshape(len(raws), objects, FRAME)
        low = frames[:, 0, :].reshape(-1)[3361:3361 + lfe_samples].copy()
        assert len(low) == lfe_samples
    return result, low


def warm_lfe(raws, tmp, samples):
    # ADR-0010 第 6 条。此处所有带 LFE 的 CBR 轨道均为整字节恒定帧长。
    stream = bytearray()
    for k, raw in enumerate((raws[-1], raws[-1], *raws)):
        word = (int.from_bytes(raw[:2], "big") & 0xc00f) | (k << 4)
        stream.extend(FILL.sync(word.to_bytes(2, "big") + raw[2:]))
    path = tmp / "preroll.ac4"
    path.write_bytes(stream)
    result = {}
    for mode in ("core", "objects"):
        pcm = render(path, tmp, mode, (len(raws) + 4) * FRAME)
        result[mode] = pcm[7488:7488 + samples, 3].astype("<i2", copy=True)
        assert len(result[mode]) == samples
    return result


@cache
def fixed_lfe(path, objects, samples, work):
    raws = FILL.raw_packets(path.read_bytes())
    with TemporaryDirectory(dir=work) as td:
        tmp = Path(td)
        baseline = warm_lfe(raws, tmp, samples)
        _, baseline["iclforge"] = forge(raws, tmp, objects, samples)
        return baseline


def ratios(ref, error):
    return 10 * np.log10(np.asarray(ref) / np.asarray(error))


def measure(reference, output):
    x = reference.reshape(-1, FRAME)
    y = output.reshape(-1, FRAME)
    err = y - x
    signal_power = (x * x).sum(axis=1)
    error_power = (err * err).sum(axis=1)
    full = float(ratios(signal_power.sum(), error_power.sum()))
    freqs = np.fft.rfftfreq(FRAME, 1 / 48000)
    mask = freqs < 18000
    weights = np.where(freqs[mask] == 0, 1, 2)
    def low_energy(a):
        return (abs(np.fft.rfft(a, axis=1)[:, mask]) ** 2 * weights).sum(axis=1)
    signal_low, error_low = low_energy(x), low_energy(err)
    low = float(ratios(signal_low.sum(), error_low.sum()))
    window = np.hanning(FRAME + 1)[:-1]
    def bands(a):
        power = abs(np.fft.rfft(a * window, axis=1)) ** 2
        return np.stack([power[:, (freqs >= center * 10**(-0.05))
                                  & (freqs < center * 10**0.05)].sum(axis=1)
                         for center in CENTERS], axis=1)
    ref, dec = bands(x), bands(y)
    included = (ref > 0) & (ref >= ref.sum(axis=1, keepdims=True) * 0.001)
    integrated = [round(float(ratios(b.sum(), a.sum())), 5) if a.sum() else None
                  for a, b in zip(ref.T, dec.T, strict=True)]
    def band_range(selection):
        values = ratios(dec[selection], ref[selection])
        return [round(float(values.min()), 5), round(float(values.max()), 5)]
    def frame_stats(signal, noise):
        snrs = np.sort(ratios(signal, noise))
        return [round(float(v), 5) for v in (snrs[0], snrs[(len(snrs)-1)//2], snrs[-1])]
    return dict(fullband_snr_db=round(full, 5), below_18khz_snr_db=round(low, 5),
                fullband_frame_min_median_max_db=frame_stats(signal_power, error_power),
                below_18khz_frame_min_median_max_db=frame_stats(signal_low, error_low),
                frame_snr=(ratios(signal_power, error_power), ratios(signal_low, error_low)),
                third_octave_db=integrated, frame_band_error_range_db=band_range(included),
                below_18khz_frame_band_error_range_db=band_range(included & (CENTERS * 10**0.05 <= 18000)))


def quality(work, compare, pcm, tmp):
    wave = tmp / "core.wav"
    sf.write(wave, pcm, 48000, subtype="PCM_16")
    result = {}
    for index, (name, channel) in enumerate(SPEAKERS):
        path = work / "noise" / f"pink-{index}.wav"
        reference, sample_rate = sf.read(path, dtype="float64")
        assert sample_rate == 48000 and len(reference) == 196608
        output = pcm[3392:3392 + len(reference), channel].astype(float) / 32768
        scores = measure(reference, output)
        report = subprocess.check_output([compare, "--band-limit", "18000", path, wave, "3392", str(channel)],
                                         text=True)
        for label, key in (("overall SNR", "fullband_snr_db"), ("passband overall SNR", "below_18khz_snr_db")):
            value = float(re.search(rf"^{label}: ([-.\d]+) dB", report, re.M)[1])
            assert abs(value - scores[key]) <= 0.0051, (name, label, value, scores[key])
        bounds = re.search(r"^band energy error: min ([-.\d]+) dB .*?, max ([-.\d]+) dB", report, re.M)
        assert bounds and np.allclose(np.array(bounds.groups(), dtype=float),
                                      scores["below_18khz_frame_band_error_range_db"], atol=0.0051, rtol=0)
        result[name] = scores
    return result


def verify(work, compare, case):
    prefix = case.group == "first"
    dest = work / "prefix" if prefix else work / "mac" / case.key
    sync = dest / (case.scene + ".ac4")
    raws = FILL.raw_packets(sync.read_bytes())
    total_objects = case.objects + case.lfe
    row = dict(scene=case.scene, mode=case.mode, target_bps=case.rate_bps,
               frames=len(raws), objects_each_frame=total_objects, rendered_samples_per_channel={})
    with TemporaryDirectory(dir=work) as td:
        tmp = Path(td)
        icl, low = forge(raws, tmp, total_objects, case.samples if case.lfe else 0)
        row["iclforge_f32le_sha256"] = icl["essence_f32le_sha256"]
        for mode in ("core", "objects"):
            raw_pcm = render(sync, tmp, mode, (len(raws) + 2) * FRAME)
            edited = render(sync.with_suffix(".mp4"), tmp, mode, case.samples)
            row["rendered_samples_per_channel"][mode] = [len(raw_pcm), len(edited)]
            if case.scene == "noise5" and mode == "core":
                row["quality"] = quality(work, compare, raw_pcm, tmp)
                row["mp4_equals_raw_core_program"] = bool(np.array_equal(edited, raw_pcm[3392:3392 + case.samples]))
        if case.lfe:
            samples = warm_lfe(raws, tmp, case.samples)
            samples["iclforge"] = low
            fixed = fixed_lfe(fixed_source(work, case), total_objects, case.samples, work)
            checks = {}
            for mode, actual in samples.items():
                other = fixed[mode]
                assert actual.dtype == other.dtype and len(actual) == len(other) == case.samples
                # 对 float32 也按位核对，包括零的符号。
                width = actual.itemsize
                different = np.any(actual.view("u1").reshape(-1, width) != other.view("u1").reshape(-1, width), axis=1)
                differences = int(np.count_nonzero(different))
                assert differences == 0, (case.key, mode, differences)
                checks[mode] = dict(samples=case.samples, different=differences, sha256=sha(actual.tobytes()))
            row["lfe_vs_fixed"] = checks
    return row


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("work", type=Path)
    p.add_argument("forge_probe", type=Path)
    p.add_argument("m1_compare", type=Path)
    p.add_argument("--jobs", type=int, default=2)
    args = p.parse_args()
    work = args.work.resolve()
    FILL.FORGE = args.forge_probe.resolve()
    cases_to_decode = [*cases(), CROP]
    with ThreadPoolExecutor(args.jobs) as pool:
        rows = []
        for case, row in zip(cases_to_decode, pool.map(lambda c: verify(work, args.m1_compare.resolve(), c),
                                                       cases_to_decode), strict=True):
            rows.append(row)
            print(case.scene, case.mode, row["target_bps"], flush=True)
    save(work / "decodes.json", [{k: v for k, v in row.items() if k != "quality"} for row in rows])
    scores = {(row["mode"], row["target_bps"]): row["quality"] for row in rows if "quality" in row}
    margins = {}
    for mode in ("simple", "aspx"):
        paired = []
        for channel, _ in SPEAKERS:
            high, low = (scores[mode, rate][channel] for rate in (1500000, 768000))
            for key in ("fullband_snr_db", "below_18khz_snr_db"):
                assert high[key] >= low[key], (mode, channel, key)
            paired.append(np.asarray(high["frame_snr"]) - np.asarray(low["frame_snr"]))
        margins[mode] = {}
        for name, delta in zip(("fullband", "below_18khz"), np.concatenate(paired, axis=1), strict=True):
            margins[mode][name] = dict(channel_frames=delta.size, lower_at_1500=int((delta < 0).sum()),
                                      min_db=round(float(delta.min()), 5), max_db=round(float(delta.max()), 5))
    for channels in scores.values():
        for channel in channels.values():
            del channel["frame_snr"]
    save(work / "quality.json", dict(centers_hz=[round(float(f), 6) for f in CENTERS],
         paired_frame_snr_increase_1500_vs_768=margins,
         tracks=[dict(mode=mode, target_bps=rate, channels=channels) for (mode, rate), channels in scores.items()]))
