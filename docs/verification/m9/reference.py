"""独立空间参照。输入为房间坐标，列号由外部样本的核心网格决定。"""

import itertools
import json
from fractions import Fraction
from functools import lru_cache
from math import cos, pi, sin
from pathlib import Path

import numpy as np

GRID_FILE = Path(__file__).resolve().parents[1] / "m4-core-grid-11a43f0.json"


@lru_cache
def anchors(width):
    """以 OAMD 的整数坐标重建声像目标。TS103448:v1.1.1 表 A.3、A.8、A.7、A.5。"""
    rows = json.loads(GRID_FILE.read_text())["positions_by_fullband_core_width"][str(width)]
    positions = []
    for x, y, z in rows:
        if z:
            # 顶部两列向内缩，顶前/顶后也沿 Y 轴内缩。
            positions.append((0.25 + x / 124, 0.25 + y / 124, 1.0))
        else:
            positions.append((x / 62, y / (62 if width == 11 else 124), 0.0))
    return tuple(positions)


def split(value, grid):
    """只在相邻的两个坐标之间插值。超出范围钳位到端点。"""
    values = sorted(set(grid))
    if value <= values[0]:
        return {values[0]: 1.0}
    if value >= values[-1]:
        return {values[-1]: 1.0}
    for lo, hi in itertools.pairwise(values):
        if value == hi:
            return {hi: 1.0}
        if value < hi:
            t = pi / 2 * (value - lo) / (hi - lo)
            return {lo: cos(t), hi: sin(t)}
    raise ValueError(value)


def gains(width, xyz):
    # TS103448:v1.1.1:5.2.2。按层、排、列求增益，独立于编码器逐目标查邻点的实现。
    x, y, z = map(float, xyz)
    x, y = (x + 1) / 2, (1 - y) / 2
    targets = anchors(width)
    result = np.zeros(width)
    for az, gz in split(z, (t[2] for t in targets)).items():
        plane = [t for t in targets if t[2] == az]
        for ay, gy in split(y, (t[1] for t in plane)).items():
            for ax, gx in split(x, (t[0] for t in plane if t[1] == ay)).items():
                result[targets.index((ax, ay, az))] = gz * gy * gx
    return result


def grid_position(width, column):
    x, y, z = anchors(width)[column]

    # 0.25 与 0.75 不在 0..62 的整数网格。向外取相邻格，单列路由仍应为 1。
    def outer(v):
        raw = min(v, 1 - v) * 62
        return int(raw) if v <= 0.5 else 62 - int(raw)

    return (Fraction(outer(x) - 31, 31), Fraction(31 - outer(y), 31), int(z))


def probe_matrix(samples, frequencies, rate=48000):
    """逐路投影到互相正交的原始标记，返回幅度矩阵及最大标记在错误列上的行号。"""
    bins = np.array(frequencies) * samples.shape[1] / rate
    if (
        not np.allclose(bins, np.rint(bins), rtol=0, atol=1e-8)
        or len(set(bins)) != len(bins)
        or min(bins) <= 0
        or max(bins) >= samples.shape[1] / 2
        or len(bins) != samples.shape[0]
    ):
        raise ValueError("标记须为不同的整周期正频率，每列一个")
    amplitude = np.abs(np.fft.rfft(samples, axis=1)[:, np.rint(bins).astype(int)]) * (2 / samples.shape[1])
    lost = np.flatnonzero((np.argmax(amplitude, axis=1) != np.arange(len(bins))) | (np.diag(amplitude) == 0))
    return amplitude, lost.tolist()
