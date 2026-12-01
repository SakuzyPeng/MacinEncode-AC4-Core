"""ADR-0005 输入预检、ADR-0010 第 5 条的带限参照及两种口径的计分。

逆变换与 KBD 重叠窗见 TS103190-1:v1.4.1:5.5.2、TS103190-1:v1.4.1:5.5.3。
0–27 线来自 Part 1 表 B.4 的前七个比例因子带。输入预检和音质门限取自 ADR。
"""

import numpy as np
from numpy.lib.stride_tricks import sliding_window_view
from scipy.fft import dct
from scipy.signal.windows import kaiser_bessel_derived

HOP = 2048
RATE = 48000
LINES = 28
KBD = kaiser_bessel_derived(2 * HOP, 3 * np.pi)
PHASE = np.pi / HOP * (np.arange(2 * HOP)[:, None] + 0.5 + HOP / 2)
COSINE = np.cos(PHASE * (np.arange(LINES) + 0.5))


def blocks(signal, mode):
    # 包括与输入有交集的最后一个长块。部分尾帧还需一个后继长块才能重建。
    count = (len(signal) + HOP - 1) // HOP
    padded = np.pad(signal, (HOP, (count + 1) * HOP - len(signal)), mode=mode)
    return sliding_window_view(padded, 2 * HOP)[::HOP] * KBD


def mdct(windowed):
    a, b, c, d = np.split(windowed, 4, axis=1)
    return dct(np.concatenate((-d - c[:, ::-1], a - b[:, ::-1]), axis=1), type=4, axis=1)


def overlap(blocks, length):
    return (blocks[:-1, HOP:] + blocks[1:, :HOP]).ravel()[:length]


def project_28(windowed, length):
    low = 2 * (windowed @ COSINE)
    return low, overlap((low @ COSINE.T) * (KBD / HOP), length)


def precheck(signal):
    spectrum = mdct(blocks(signal, "symmetric"))
    energy = spectrum ** 2 / (2 * HOP ** 2)
    power, outside = energy.sum(axis=1), energy[:, LINES:].sum(axis=1)
    failed = np.flatnonzero(outside > np.maximum(0.01 * power, 1e-10))
    fraction = np.divide(outside, power, out=np.zeros_like(power), where=power > 0)
    return dict(max_outside_percent=round(100 * float(fraction.max()), 6),
                first_rejected=int(failed[0]) if len(failed) else None)


def references(signal):
    windowed = blocks(signal, "constant")
    # 全谱 DCT-IV 对照核对窗、标度和首尾重叠。28 线另以直接余弦求和计算。
    spectrum = mdct(windowed)
    mid = dct(spectrum, type=4, axis=1) / (2 * HOP)
    inverse = np.concatenate((mid[:, HOP // 2:], -mid[:, ::-1], -mid[:, :HOP // 2]), axis=1)
    np.testing.assert_allclose(overlap(inverse * KBD, len(signal)), signal, atol=5e-14, rtol=0)
    low, limited = project_28(windowed, len(signal))
    np.testing.assert_allclose(low, spectrum[:, :LINES], atol=1e-9, rtol=0)
    mixed = signal.copy()
    edges = []
    for j, start in enumerate(range(0, len(signal), HOP)):
        if start < HOP or start + 2 * HOP > len(signal):
            edges.append(j)
            mixed[start:start + HOP] = limited[start:start + HOP]
    return mixed, edges


FREQ = np.fft.rfftfreq(HOP, 1 / RATE)
EXP = np.arange(-17, 14)
LOWER, UPPER = (1000 * 10 ** ((2 * EXP + sign) / 20) for sign in (-1, 1))
BANDS = ((FREQ[:, None] >= LOWER) & (FREQ[:, None] < UPPER)).astype(float)
HANN = 0.5 - 0.5 * np.cos(2 * np.pi * np.arange(HOP) / HOP)


def frame_grid(samples):
    return np.pad(samples, (0, -len(samples) % HOP)).reshape(-1, HOP)


def band_energy(grid):
    return np.abs(np.fft.rfft(grid * HANN, axis=1)) ** 2 @ BANDS


def quality(original, reference, output):
    # 稳态电平取原生输出。SNR 和频带沿用 ADR-0005 的 PCM16 精度。
    rounded = np.clip(np.rint(output * 32768), -32768, 32767) / 32768
    ref, out = frame_grid(reference), frame_grid(rounded)
    power = (ref ** 2).sum(axis=1)
    error = ((ref - out) ** 2).sum(axis=1)
    assert (power > 0).all() and (error > 0).all()  # 本组所有节目帧都有信号
    snr = 10 * np.log10(power / error)
    overall = 10 * np.log10(power.sum() / error.sum())
    median = np.sort(snr)[(len(snr) - 1) // 2]
    middle = slice(len(output) // 4, 3 * len(output) // 4)
    level = 10 * np.log10(np.sum(output[middle] ** 2) / np.sum(original[middle] ** 2))
    rp, yp = band_energy(ref), band_energy(out)
    selected = (rp > 0) & (rp >= 0.001 * rp.sum(axis=1, keepdims=True)) & (UPPER <= 328.125)
    bands = 10 * np.log10(yp[selected] / rp[selected])
    gates = dict(overall=overall >= 25, minimum=snr.min() >= 20, median=median >= 25,
                 steady_rms=abs(level) <= 0.10, bands=(abs(bands) <= 4).all())
    return dict(overall_db=round(float(overall), 4), minimum_db=round(float(snr.min()), 4),
                median_db=round(float(median), 4), first_db=round(float(snr[0]), 4),
                last_db=round(float(snr[-1]), 4), below_20=np.flatnonzero(snr < 20).tolist(),
                steady_rms_db=round(float(level), 6), judged_band_cells=len(bands),
                band_range_db=[round(float(f(bands)), 4) for f in (min, max)] if len(bands) else [],
                failures=[name for name, passed in gates.items() if not passed])
