"""冻结源信号族和时间线的归属。移位、截片、音量和编码参数的变化不构成新的独立材料。"""

import hashlib
import json
import sys
from dataclasses import dataclass
from fractions import Fraction
from pathlib import Path

import numpy as np
import soundfile as sf

# 隔离三组源和轨迹。历史验收集仅作回归，不作为 M9 的保留集。
SPLITS = {"calibration": 0xCA1030, "development": 0xDE1030, "acceptance": 0xAC1030}
COUNTS = (15, 17, 18, 20)
LENGTH = 32768
RATE = 48000


@dataclass(frozen=True)
class Voice:
    signal: np.ndarray
    position: tuple
    events: tuple = ()
    gain: int | str = 0


def scenes(group, n, *, overflow=False):
    """每个对象有独立源。包含跨层、同位置和水平声场，时间线在采样网格上离散跳变。"""
    seed = SPLITS[group]
    rng = np.random.Generator(np.random.PCG64([seed, n]))
    t = np.arange(LENGTH) / RATE
    field = [
        (-1, 1, 0),
        (1, 1, 0),
        (0, 1, 0),
        (-1, 0, 0),
        (1, 0, 0),
        (-1, 1, 1),
        (1, 1, 1),
        (-1, -1, 1),
        (1, -1, 1),
        (-1, -1, 0),
        (1, -1, 0),
        (-1, 0, 1),
        (1, 0, 1),
    ]
    voices = []
    for i in range(n):
        # 有限带宽与全带有色噪声混合。独立频率标记用于报告对象串扰。
        freq = (i + 1) * 375
        spectrum = np.fft.rfft(rng.standard_normal(LENGTH))
        hz = np.fft.rfftfreq(LENGTH, 1 / RATE)
        spectrum /= np.sqrt(np.maximum(hz, 150.0))
        if i % 3:
            spectrum[np.abs(hz - freq) > rng.integers(600, 2200)] = 0
        noise = np.fft.irfft(spectrum)
        tone = np.sin(2 * np.pi * freq * t + rng.uniform(-np.pi, np.pi))
        signal = 0.008 * (noise / np.std(noise) + 0.65 * tone)
        if i % 4 == 3:
            signal[: rng.integers(2600, 8000)] = 0
        if i % 5 == 4:
            signal[-rng.integers(2000, 6000) :] = 0
        p = field[i % len(field)]
        if i >= len(field):
            p = (
                Fraction(int(rng.integers(-30, 31)), 31),
                Fraction(int(rng.integers(-30, 31)), 31),
                Fraction(int(rng.integers(0, 16)), 15),
            )
        if n == 15 and i >= 5:
            p = (*p[:2], 0)
        events = ()
        if n > 15 and i % 3 == 1:
            # 跳变时刻在同一帧内相隔整倍数个时隙。
            at = 32 * int(rng.integers(273, 316))
            # 每帧的初始块之后至多再写六个时刻。第七个对象的位置跳变移至下一帧。
            if i == 19 and not overflow:
                at += 2048
            events = ((at, (-p[0], -p[1], 1 - p[2])), (at + 12288, p))
        voices.append(Voice(signal.astype("<f4"), p, events))
    return voices


def text_position(xyz):
    return " ".join(map(str, xyz))


def scene_text(voices):
    lines = []
    for i, v in enumerate(voices):
        lines += [f"object o{i}.wav", "position " + text_position(v.position), f"gain {v.gain}"]
        lines.extend(f"event {s} 0 position {text_position(pos)}" for s, pos in v.events)
    return "\n".join(lines) + "\n"


def materialize(folder, voices, low=None):
    folder.mkdir(parents=True)
    for i, v in enumerate(voices):
        sf.write(folder / f"o{i}.wav", v.signal, RATE, subtype="FLOAT")
    scene = scene_text(voices)
    if low is not None:
        sf.write(folder / "low.wav", low, RATE, subtype="FLOAT")
        scene += "lfe low.wav\n"
    path = folder / "scene.txt"
    path.write_text(scene)
    return path


def block_count(voices):
    slots = {}
    for voice in voices:
        for t, _ in voice.events:
            slots.setdefault(t // 2048, {0}).add(t % 2048)
    return max(map(len, slots.values()), default=1)


def manifest():
    out = {}
    sources = set()
    for group, seed in SPLITS.items():
        out[group] = {"seed": seed, "scenes": {}}
        for n in COUNTS:
            voices = scenes(group, n)
            assert block_count(voices) <= 7
            raw = [v.signal.tobytes() for v in voices]
            for signal in raw:
                sha = hashlib.sha256(signal).hexdigest()
                assert sha not in sources
                sources.add(sha)
            out[group]["scenes"][str(n)] = {
                "samples": LENGTH,
                "pcm_sha256": hashlib.sha256(b"".join(raw)).hexdigest(),
                "metadata_sha256": hashlib.sha256(scene_text(voices).encode()).hexdigest(),
            }
            if n == 20:
                negative = scenes(group, n, overflow=True)
                assert block_count(negative) == 8
                assert [v.signal.tobytes() for v in negative] == raw
                out[group]["scenes"][str(n)]["overflow_metadata_sha256"] = hashlib.sha256(
                    scene_text(negative).encode()
                ).hexdigest()
    return out


if __name__ == "__main__":
    if not __debug__:
        raise RuntimeError("run without -O")
    if len(sys.argv) != 2:
        raise SystemExit("usage: materials.py manifest.json")
    Path(sys.argv[1]).write_text(json.dumps(manifest(), indent=1) + "\n")
