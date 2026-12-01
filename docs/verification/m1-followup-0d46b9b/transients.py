"""按 ADR-0003 逐帧比较两种量化策略、两个解码器和未量化的 QMF 对照。"""

import argparse
import math
from pathlib import Path
import re
import subprocess
from tempfile import TemporaryDirectory

import numpy as np
from numpy.lib.stride_tricks import sliding_window_view
import soundfile as sf

from common import DRP_DELAY, HOP, LIB_DELAY, RATE, drp_pcm, encode, lib_pcm, save, sha
from check_m4_aspx import reference_tables

CASES = [
    ("standard", None, 0, 480),
    ("second", 20261126, 317, 480),
    ("shift0", 20261127, 0, 480),
    ("shift700", 20261128, 700, 480),
    ("shift1600", 20261129, 1600, 480),
    ("edge", 20261130, 2047, 480),
    ("edge_minus_one", 20261130, 2046, 480),
    ("edge_plus_one", 20261130, 2048, 480),
    ("interior_edge", 20261130, 4095, 480),
    ("new_edge", 3701, 2047, 480),
    ("fast_decay", 3702, 1536, 120),
]


def burst(seed, onset, decay):
    pcm = np.zeros(96 * HOP, dtype=np.float32)
    rng = np.random.Generator(np.random.PCG64(seed))
    env = 0.1 * np.exp(-np.arange(10 * decay) / decay)
    for i in range(16):
        start = onset + i * 12672
        pulse = rng.normal(size=len(env)) * env
        segment = pcm[start:start + len(env)]
        segment[:] = pulse[:len(segment)]
    return pcm


def qmf(pcm, qwin, bands, lead):
    # TS103190-1:v1.4.1:5.7.3.2、5.7.4.2，伪代码 65/66。64 样本一个时隙。
    x = np.pad(pcm, (576 + lead, 1280))
    slots = sliding_window_view(x, 640)[::64, ::-1]
    folded = (slots * qwin).reshape(-1, 5, 128).sum(axis=1)
    band = np.arange(bands) + 0.5
    n = 2 * np.arange(128)
    analysis = np.exp((1j * np.pi / 128) * np.outer(n - 1, band))
    synthesis = np.exp((1j * np.pi / 128) * np.outer(band, n - 255))
    z = ((folded @ analysis) @ synthesis).real / 64
    y = np.zeros((len(z), 64))
    for lag, weights in enumerate(qwin.reshape(10, 64)):
        half = (lag % 2) * 64
        y[lag:] += z[:len(z) - lag, half:half+64] * weights
    return y.ravel()[lead + 577:lead + 577 + len(pcm)]


def pcm16(x):
    return np.rint(np.asarray(x, dtype=np.float64) * 32768).clip(-32768, 32767).astype("<i2")


def report(examples, wav, samples, limited, tmp):
    out = tmp / "compare.wav"
    # m1_compare 对 Librempeg 在原生 float32 有限值检查后舍入。48 带路径直接传 PCM16。
    sf.write(out, samples, RATE, subtype="PCM_16" if limited else "FLOAT")
    flags = ["--band-limit", "18000"] if limited else ["--pcm16-metrics"]
    text = subprocess.check_output([examples / "m1_compare", *flags, wav, out, "0", "0"], text=True)
    rows = {}
    for frame, lo, hi in re.findall(r"^\s*(\d+)[ \t]+\S+[ \t]+\S+[ \t]+\S+[ \t]+(\S+)[ \t]+(\S+)$", text, re.M):
        if lo != "-":
            rows[int(frame)] = (float(lo), float(hi))
    prefix = "passband " if limited else ""
    overall = re.search(rf"^{prefix}overall SNR: (\S+) dB", text, re.M)
    return rows, float(overall[1])


def limits(row):
    low, high = row
    return (min(-21, math.floor(low)) if math.isfinite(low) else -math.inf,
            max(6, math.ceil(high)) if math.isfinite(high) else 6)


def display(row):
    return [n if math.isfinite(n) else str(n) for n in row]


def failures(measured, control):
    assert measured.keys() == control.keys()
    result = {}
    for k, (lo, hi) in measured.items():
        lower, upper = limits(control[k])
        if lo < lower or hi > upper:
            result[k] = dict(db=display((lo, hi)), allowed_db=display((lower, upper)))
    return result


def run_case(examples, libre, injected, standard, case, tmp, qwin):
    name, seed, onset, decay = case
    if seed is None:
        wav = standard
        x, rate = sf.read(wav, dtype="float32")
        assert rate == RATE and x.ndim == 1
    else:
        x = burst(seed, onset, decay)
        wav = tmp / "bursts.wav"
        sf.write(wav, x, RATE, subtype="FLOAT")
    count = (len(x) + DRP_DELAY + HOP - 1) // HOP
    qmf_input = tmp / "imdct.f32"
    np.pad(x * 32768, (HOP, (count - 1)*HOP - len(x))).astype("<f4").tofile(qmf_input)
    direct, _ = report(examples, wav, x, False, tmp)
    limited, _ = report(examples, wav, pcm16(qmf(x, qwin, 48, 352)), True, tmp)
    case_result = dict(name=name, seed=seed, first_onset=onset, decay_samples=decay,
                       input_f32le_sha256=sha(x.astype("<f4").tobytes()), streams=[])
    boundary = onset // HOP
    for cap in (136, 160):
        for mode in ("adaptive", "refine"):
            sync = encode(examples, tmp / f"{mode}-{cap}", wav, mode, cap)
            native = lib_pcm(libre, sync)
            assert len(native) == count * HOP
            if cap == 136 and mode == "adaptive":
                # 同一构建不注入时逐样本核对独立发行二进制。注入时保留 QMF 的原始状态和时序。
                assert np.array_equal(native, lib_pcm(injected, sync))
                bypass = lib_pcm(injected, sync, qmf_input)
                assert len(bypass) == len(native)
                bypass = bypass[LIB_DELAY:LIB_DELAY + len(x)]
                spec = qmf(x, qwin, 64, 0)
                full, _ = report(examples, wav, bypass, False, tmp)
                spec_rows, _ = report(examples, wav, pcm16(spec).astype(float)/32768, False, tmp)
                delta = np.max(np.abs(bypass - spec)) * 32768
                assert delta < 0.25
                case_result.update(qmf64_model_peak_delta_lsb=round(float(delta), 5),
                                   qmf64_model_boundary_db=display(spec_rows[boundary]) if boundary in spec_rows else None,
                                   direct_boundary_db=display(direct[boundary]) if boundary in direct else None,
                                   qmf64_boundary_db=display(full[boundary]) if boundary in full else None)
                if onset:
                    case_result["qmf64_pre_onset"] = pre_onset(bypass, onset)
            lib = native[LIB_DELAY:LIB_DELAY+len(x)]
            drp = drp_pcm(sync.with_suffix(".mp4"))
            assert len(drp) == len(x)
            lr, lib_snr = report(examples, wav, lib, False, tmp)
            dr, drp_snr = report(examples, wav, drp, True, tmp)
            size = sync.stat().st_size
            row = dict(cap=cap, mode=mode, bytes=size, kbps=round(8*size*RATE/len(x)/1000, 3),
                       ac41_sha256=sha(sync.read_bytes()), lib_snr_db=lib_snr, drp_passband_snr_db=drp_snr,
                       lib_direct_failures=failures(lr, direct), lib_qmf64_failures=failures(lr, full),
                       drp_qmf48_failures=failures(dr, limited), eligible_frames=len(lr))
            if boundary in lr:
                row["lib_boundary_db"] = display(lr[boundary])
            if onset:
                row["lib_pre_onset"] = pre_onset(lib, onset)
            case_result["streams"].append(row)
    return case_result


def pre_onset(pcm, onset):
    interval = pcm[max(0, onset - HOP):onset]
    return dict(peak_lsb=round(float(np.max(np.abs(interval))) * 32768, 5),
                nonzero_pcm16=int(np.count_nonzero(pcm16(interval))))


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    for name in ("examples", "librempeg", "injected_librempeg", "signals", "out_json"):
        p.add_argument(name, type=Path)
    args = p.parse_args()
    qwin, _ = reference_tables()
    rows = []
    for case in CASES:
        with TemporaryDirectory(dir=args.out_json.parent) as tmp:
            rows.append(run_case(args.examples.resolve(), args.librempeg.resolve(),
                                 args.injected_librempeg.resolve(), args.signals.resolve() / "noise_bursts.wav",
                                 case, Path(tmp).resolve(), qwin))
        print(case[0], flush=True)
    save(args.out_json, rows)
