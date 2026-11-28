#!/usr/bin/env python3
"""估计 ADR-0008 只用 dry 子矩阵、细量化时单个对象的电平偏差。

对象独占一个参数带时，下混为声像增益 g 乘以对象本体。5.0 布局下 TS 103 448 点声源声像（伪代码 4–6，表 A.3）
的 Σg² 为 1，最小二乘的 dry 系数即 g。系数取表 30 的细量化级后，重建电平为 Σ Q(g)·g。
在 z = 0 的 k/62 网格上逐点计算：各系数取最近级，以及各系数在相邻两级中联合取最优，报告偏差最大值和超过 0.10 dB 的位置数。

用法：

    python3 tools/check_ajoc_dry_quantization.py
"""

from __future__ import annotations

import itertools
import math

# 表 30：细量化 dry 值为 (q − 50) × 0.10009765625，q 为 0–100（`TS103190-2:v1.3.1:5.7.3.3`）。
STEP = 0.10009765625
LEVELS = [(q - 50) * STEP for q in range(101)]
GRID = 62
THRESHOLD_DB = 0.10


def sign(value: float) -> int:
    return (value > 0) - (value < 0)


def cosine_pan(target: float, others: list[float], position: float) -> float:
    """伪代码 5、6 在一排（或一个平面）内的写法。"""
    if target >= position:
        side = [o for o in others if o < target]
        other = max(side) if side else None
    else:
        side = [o for o in others if o > target]
        other = min(side) if side else None
    if other is None:
        return 1.0
    if sign(other - position) == sign(target - position):
        return 0.0
    return math.cos((target - position) / (other - target) * math.pi / 2)


def gains(x: float, y: float) -> list[float]:
    """L、R、C、Ls、Rs 的声像增益。目标取表 A.3，全部位于 z = 0，故 Z 增益为 1。"""
    targets = [(0.0, 0.0), (1.0, 0.0), (0.5, 0.0), (0.0, 0.5), (1.0, 0.5)]
    rows = sorted({ty for _, ty in targets})
    result = []
    for tx, ty in targets:
        row = [ox for ox, oy in targets if oy == ty]
        result.append(cosine_pan(tx, row, x) * cosine_pan(ty, rows, y))
    return result


def nearest(value: float) -> float:
    return min(LEVELS, key=lambda level: abs(level - value))


def deviation_db(coefficients, g) -> float:
    return abs(20 * math.log10(sum(c * v for c, v in zip(coefficients, g)) / sum(v * v for v in g)))


def main() -> None:
    worst_nearest = (0.0, None)
    worst_best = 0.0
    over = 0
    for i in range(GRID + 1):
        for j in range(GRID + 1):
            g = gains(i / GRID, j / GRID)
            near = deviation_db([nearest(v) for v in g], g)
            pairs = [sorted(LEVELS, key=lambda level: abs(level - v))[:2] for v in g]
            best = min(deviation_db(combo, g) for combo in itertools.product(*pairs))
            if near > worst_nearest[0]:
                worst_nearest = (near, (i, j))
            worst_best = max(worst_best, best)
            over += best > THRESHOLD_DB
    total = (GRID + 1) ** 2
    i, j = worst_nearest[1]
    print(f"nearest level: max {worst_nearest[0]:.3f} dB at ({i}/{GRID}, {j}/{GRID})")
    print(f"best adjacent levels: max {worst_best:.3f} dB, {over} of {total} positions above {THRESHOLD_DB:.2f} dB")
    g = gains(8 / GRID, 0.0)
    print(f"example (8/{GRID}, 0): gains {[round(v, 4) for v in g]}, "
          f"nearest {deviation_db([nearest(v) for v in g], g):.3f} dB")


if __name__ == "__main__":
    main()
