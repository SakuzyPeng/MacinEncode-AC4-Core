#!/usr/bin/env python3
"""按 ADR-0008 从原始输入预测独占参数带的稳态对象标记，并核对读回索引和实测电平。

对象固定在 z = 0，p 是单位范数的五路声像增益，a 是编码下混时的对象线性增益。
第 6 条的秩一解为 p / (a × (1 + λ))。取表 30 的最近级后，单听对象相对增益前本体的倍率为 a × Σ pᵢ Qᵢ。
无参数时比较原始增益 0 dB 下的理想模型（λ = 0）和 M3 验收配置。check 使用验收配置的固定 λ。

    python3 tools/check_ajoc_dry_quantization.py
    python3 tools/check_ajoc_dry_quantization.py check 31 0 --indices 50 50 60 50 50 --measured-db 0.00850
"""

from __future__ import annotations

import argparse
import itertools
import math
from bisect import bisect_left
from collections.abc import Sequence

# 表 30：细量化 dry 值为 (q − 50) × 0.10009765625，q 为 0–100（`TS103190-2:v1.3.1:5.7.3.3`）。
STEP = 0.10009765625
LEVELS = [(q - 50) * STEP for q in range(101)]
GRID = 62
THRESHOLD_DB = 0.10
REGULARIZATION = 0.001  # ADR-0008 第 6 条的工程参数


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


def adjacent_indices(value: float) -> tuple[int, ...]:
    upper = bisect_left(LEVELS, value)
    if upper == len(LEVELS):
        return (upper - 1,)
    if upper == 0 or LEVELS[upper] == value:
        return (upper,)
    return (upper - 1, upper)


def level_db(pan: Sequence[float], gain: float, indices: Sequence[int]) -> float:
    amplitude = gain * math.fsum(p * LEVELS[q] for p, q in zip(pan, indices, strict=True))
    return 20 * math.log10(amplitude)


def marker_reference(pan: Sequence[float], gain: float, regularization: float) -> tuple[list[int], float]:
    indices = []
    for p in pan:
        coefficient = p / (gain * (1 + regularization))
        # 相邻索引由小到大排列，等距时保留较小的索引。
        indices.append(min(adjacent_indices(coefficient), key=lambda q: abs(LEVELS[q] - coefficient)))
    return indices, level_db(pan, gain, indices)


def scan_grid() -> None:
    worst_nearest = 0.0
    worst_position = (0, 0)
    worst_best = 0.0
    worst_regularized = 0.0
    changed = 0
    over = 0
    for i in range(GRID + 1):
        for j in range(GRID + 1):
            pan = gains(i / GRID, j / GRID)
            ideal_indices, ideal_db = marker_reference(pan, 1.0, 0.0)
            regularized_indices, regularized_db = marker_reference(pan, 1.0, REGULARIZATION)
            pairs = [adjacent_indices(p) for p in pan]
            best = min(abs(level_db(pan, 1.0, combo)) for combo in itertools.product(*pairs))
            if abs(ideal_db) > worst_nearest:
                worst_nearest = abs(ideal_db)
                worst_position = (i, j)
            worst_best = max(worst_best, best)
            worst_regularized = max(worst_regularized, abs(regularized_db))
            changed += regularized_indices != ideal_indices
            over += best > THRESHOLD_DB
    total = (GRID + 1) ** 2
    i, j = worst_position
    print(f"ideal (0 dB, λ=0), nearest level, max {worst_nearest:.3f} dB at ({i}/{GRID}, {j}/{GRID})")
    print(f"ideal, best adjacent levels, max {worst_best:.3f} dB, {over}/{total} above {THRESHOLD_DB:.2f} dB")
    print(f"M3 (0 dB, λ={REGULARIZATION}), nearest level, max {worst_regularized:.3f} dB, "
          f"indices differ from ideal at {changed}/{total} positions")
    pan = gains(8 / GRID, 0.0)
    _, example_db = marker_reference(pan, 1.0, 0.0)
    print(f"ideal example (8/{GRID}, 0), gains {[round(v, 4) for v in pan]}, nearest {example_db:+.3f} dB")


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    commands = parser.add_subparsers(dest="command")
    check = commands.add_parser("check", help="核对稳态、独占一个参数带的对象标记")
    check.add_argument("x", type=int, choices=range(GRID + 1), metavar="X", help="原始 AC-4 房间 X 码值 0–62")
    check.add_argument("y", type=int, choices=range(GRID + 1), metavar="Y", help="原始 AC-4 房间 Y 码值 0–62")
    check.add_argument("--gain-db", type=int, choices=range(-49, 16), default=0, metavar="DB",
                       help="形成下混时对象的原始增益（−49 到 +15 整数 dB，默认 0）")
    check.add_argument("--indices", type=int, choices=range(len(LEVELS)), nargs=5, required=True,
                       metavar=("L", "R", "C", "Ls", "Rs"), help="被测对象在该带读回的五个细量化索引")
    check.add_argument("--measured-db", type=float, required=True, metavar="DB",
                       help="中置 0 dB 单听标记相对同设置 M2 参照的有符号电平差")
    args = parser.parse_args()
    if args.command is None:
        scan_grid()
        return 0

    pan = gains(args.x / GRID, args.y / GRID)
    expected, predicted_db = marker_reference(pan, 10 ** (args.gain_db / 20), REGULARIZATION)
    indices_ok = args.indices == expected
    error_db = args.measured_db - predicted_db
    level_ok = abs(error_db) <= THRESHOLD_DB
    print(f"dry indices {args.indices}, expected {expected}, {'PASS' if indices_ok else 'FAIL'}")
    print(f"marker {args.measured_db:+.5f} dB, expected {predicted_db:+.5f} dB, "
          f"error {error_db:+.5f} dB, {'PASS' if level_ok else 'FAIL'}")
    return 0 if indices_ok and level_ok else 1


if __name__ == "__main__":
    raise SystemExit(main())
