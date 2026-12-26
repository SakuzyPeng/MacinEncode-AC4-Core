"""按独立核心对象的投影测定布局误差上限。只使用本脚本的标定信号。"""

import argparse
import json
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from tempfile import TemporaryDirectory

import numpy as np
from audit import Spec, minimum, save
from materials import RATE, Voice
from measure import Tools, run_scene
from reference import anchors, grid_position

# 这些是工程设计的可接受对照与超限对照，不表示可听阈值或规范门限。
CONTROLS = ("direct", "bounded", "spill", "level", "step", "swap")
LENGTH = 28672
WINDOW = 512
AMP = 0.035


def tags(n):
    return (1 + np.arange(n)) * 750


def neighbors(n):
    pos = np.array(anchors(n))
    dist = np.linalg.norm(pos[:, None] - pos, axis=-1)
    np.fill_diagonal(dist, np.inf)
    # 同层最近目标，同距时取列号小者。用于构造独立的保真和越界对照。
    dist[pos[:, 2, None] != pos[:, 2]] = np.inf
    return np.argmin(dist, axis=1)


def scene(n, case):
    t = np.arange(LENGTH)
    source = AMP * np.sin(2 * np.pi * tags(n)[:, None] * t / RATE)
    # 8192 开始移动，20480 开始返回，运动不改变每个标记的总功率。
    ramp = np.minimum(np.clip((t - 8192) / 4096, 0, 1), np.clip((24576 - t) / 4096, 0, 1))
    if case == "step":
        ramp = np.array((t >= 8192) & (t < 20480), float)
    if case == "swap":
        source[[3, -1]] = source[[-1, 3]]
    weight = {"bounded": 1 / 8, "step": 1 / 8, "spill": 1 / 4}.get(case, 0.0) * ramp
    attenuation = {"level": -1.0, "bounded": -0.2}.get(case, 0.0)
    source *= 10 ** (ramp * attenuation / 20)
    downmix = source * np.sqrt(1 - weight**2)
    for i, k in enumerate(neighbors(n)):
        downmix[k] += weight * source[i]
    return [Voice(signal, grid_position(n, i)) for i, signal in enumerate(downmix)]


def spatial(pcm, frequency, columns, width, amplitudes):
    """512 点逐窗的目标信号能量分布。输入频率按窗正交，不从编码器获取参考增益。"""
    assert len(pcm) == width
    data = pcm[:, 4096:-4096].astype(float).reshape(width, -1, WINDOW)
    indices = np.rint(np.asarray(frequency) * WINDOW / RATE).astype(int)
    assert np.allclose(indices * RATE / WINDOW, frequency)
    power = abs(np.fft.rfft(data, axis=-1)[:, :, indices] * (2 / WINDOW)) ** 2
    total = power.sum(axis=0)
    if np.any(total <= 0):
        raise ValueError("marker lost")
    normalized = power / total
    target = np.eye(width)[:, columns]
    diff = normalized - target[:, None, :]
    center = np.einsum("kti,kd->tid", diff, anchors(width))
    direction = np.max(np.linalg.norm(center, axis=-1))
    leak = np.max(np.sum(abs(diff), axis=0) / 2)
    level = np.max(abs(10 * np.log10(total / np.square(amplitudes))))
    step = np.max(np.sum(abs(np.diff(diff, axis=1)), axis=0) / 2)
    return {
        k: float(v)
        for k, v in zip(
            ("direction", "leak", "level_db", "step"), (direction, leak, level, step), strict=True
        )
    }


def limits(measured):
    # 固定分配与幅度 1/8 的受限分配的观测上界，加 25% 工程余量后向上取整到 1e-5。
    result = {
        k: float(np.ceil(max(measured[name][k] for name in ("direct", "bounded")) * 125000) / 100000)
        for k in measured["direct"]
    }
    for case, metrics in (
        ("swap", ("direction", "leak")),
        ("spill", ("direction", "leak")),
        ("level", ("level_db",)),
        ("step", ("step",)),
    ):
        for key in metrics:
            if measured[case][key] <= result[key]:
                raise ValueError((case, key, measured[case][key], result[key]))
    return result


def main():
    p = argparse.ArgumentParser(description=__doc__)
    for name in ["encoder", "linux", "probe", "cold", "work", "output"]:
        p.add_argument(name, type=lambda x: Path(x).resolve())
    args = p.parse_args()
    tools = Tools(args.encoder, args.linux, args.probe, args.cold)

    def one(cfg):
        n, fmt, case = cfg
        voices = scene(n, case)
        spec = Spec(n, n, minimum(n, n), mode=fmt)
        with TemporaryDirectory(dir=args.work) as wd:
            row, (core, _), _ = run_scene(tools, Path(wd), voices, spec, playback=False)
            values = spatial(core, tags(n), np.arange(n), n, AMP)
            return cfg, (values, row["hashes"])

    cases = [(n, fmt, c) for n in (5, 7, 9, 11) for fmt in ("simple", "aspx") for c in CONTROLS]
    with ThreadPoolExecutor(4) as pool:
        rows = dict(pool.map(one, cases))
    result = {}
    for n, fmt, _ in cases[:: len(CONTROLS)]:
        data = {c: rows[n, fmt, c][0] for c in CONTROLS}
        caps = limits(data)
        print(n, fmt, json.dumps(caps), flush=True)
        result[f"{n}-{fmt}"] = {
            "metrics": data,
            "limits": caps,
            "hashes": {c: rows[n, fmt, c][1] for c in CONTROLS},
        }
    save(args.output, result)


if __name__ == "__main__":
    main()
