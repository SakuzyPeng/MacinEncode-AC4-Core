"""DRP 两种模式及 ICLForge 连续解码。统计以未量化下混及各输入对象为参照。"""

import argparse
from concurrent.futures import ThreadPoolExecutor
from fractions import Fraction
from functools import lru_cache
from pathlib import Path
from tempfile import TemporaryDirectory
import sys

import numpy as np
import soundfile as sf

from cases import ROOT, Case, cases, save, sha
from audio import CENTERS, FRAME, SPEAKERS, render
from structure import FILL

sys.path.insert(0, str(ROOT / "tools"))
from check_ajoc_dry_quantization import gains


@lru_cache(maxsize=12)
def references(inputs, scene):
    path = inputs / scene / "scene.txt"
    sources = []
    events = []
    for line in path.read_text().splitlines():
        args = line.split()
        if args[0] == "object":
            audio, rate = sf.read(path.parent / args[1])
            assert rate == 48000 and audio.ndim == 1
            sources.append(audio)
            events.append([])
        elif args[0] == "gain":
            assert float(args[1]) == 0
        else:
            if args[0] == "position":
                time, pos = 0, args[1:]
            else:
                assert args[0] == "event" and args[2:4] == ["0", "position"]
                time, pos = int(args[1]), args[4:]
            x, y, z = map(Fraction, pos)
            assert not z
            events[-1].append((time, gains(float((x + 1) / 2), float((1 - y) / 2))))
    objects = np.stack(sources)
    core = np.zeros((5, objects.shape[1]))
    for data, schedule in zip(sources, events, strict=True):
        for (start, pan), stop in zip(schedule, [t for t, _ in schedule[1:]] + [len(data)], strict=True):
            # 网格上余弦端点为零，排除浮点 cos(π/2) 的舍入残差。
            weights = np.where(np.abs(pan) < 1e-15, 0.0, pan)
            core[:, start:stop] += weights[:, None] * data[start:stop]
    return objects, core


def snr(reference, output):
    return float(10 * np.log10(np.sum(reference**2) / np.sum((output - reference) ** 2)))


def band_errors(reference, output):
    # 2048 点周期 Hann 窗，末尾不满一帧的节目采样补零后计入累计能量。
    bins = np.fft.rfftfreq(FRAME, 1 / 48000)

    def powers(pcm):
        blocks = np.pad(pcm, (0, -len(pcm) % FRAME)).reshape(-1, FRAME)
        return (abs(np.fft.rfft(blocks * np.hanning(FRAME + 1)[:-1], axis=1)) ** 2).sum(axis=0)

    ref, dec = powers(reference), powers(output)
    errors = []
    for center in CENTERS:
        band = (bins >= center * 10**-0.05) & (bins < center * 10**0.05)
        a, b = ref[band].sum(), dec[band].sum()
        errors.append(None if a == 0 else "-inf" if b == 0 else round(float(10 * np.log10(b / a)), 5))
    return errors


def score(c, work, tmp):
    out = work / "mac" / c.key
    (sync,) = out.glob("*.ac4")
    frames = FILL.raw_packets(sync.read_bytes())
    n = len(frames)
    row = {"pcm_sha256": {}}
    core_program = None
    for mode in ("core", "objects"):
        pcm = render(sync, tmp, mode, (n + 2) * FRAME)
        edited = render(sync.with_suffix(".mp4"), tmp, mode, c.samples)
        row["pcm_sha256"][f"drp_{mode}_ac41"] = sha(pcm.astype("<i2", copy=False).tobytes())
        row["pcm_sha256"][f"drp_{mode}_mp4"] = sha(edited.astype("<i2", copy=False).tobytes())
        if mode == "core":
            core_program = pcm[3392 : 3392 + c.samples].astype(float).T / 32768
            assert np.array_equal(pcm[3392 : 3392 + c.samples], edited), c.key
    count = c.objects + c.lfe
    result = FILL.iclforge(frames, tmp, count)
    row["pcm_sha256"]["icl_objects"] = result["essence_f32le_sha256"]
    if c.scene in ("panned", "panned-solo"):
        essence = np.fromfile(tmp / "icl.ess", dtype="<f4").reshape(n, count, FRAME)
        weak = essence[:, int(c.lfe), :].reshape(-1)[16384:32768]
        row["weak_steady_sha256"] = sha(weak.tobytes())
    if c.rate:
        objects, core = references(work / "inputs", c.scene)
        raw = np.fromfile(tmp / "icl.ess", dtype="<f4").reshape(n, count, FRAME)
        actual = raw.transpose(1, 0, 2).reshape(count, -1)[int(c.lfe) :, 3361 : 3361 + c.samples]
        assert actual.shape == objects.shape
        scores = [snr(a, b) for a, b in zip(objects, actual, strict=True)]
        row.update(
            mean_db=float(np.mean(scores)),
            minimum_db=min(scores),
            object_snr_db=scores,
            core_snr_db={
                speaker: snr(a, core_program[ch])
                for (speaker, ch), a in zip(SPEAKERS, core, strict=True)
                if np.any(a)
            },
            object_third_octave_db=[band_errors(a, b) for a, b in zip(objects, actual, strict=True)],
        )
    return row


def compare(matrix, tracks):
    fixed_equal = {}
    routed = {}
    gates = {}
    for c in matrix:
        if c.scene == "panned":
            solo = tracks[Case("panned-solo", c.mode, c.lfe, 0, c.bands).key]
            routed[c.key] = tracks[c.key]["weak_steady_sha256"] == solo["weak_steady_sha256"]
        if not c.rate:
            if c.scene == "transition":
                ref = Case(c.scene, c.mode, c.lfe, 0, c.bands)
            else:
                ref = Case(c.scene, c.mode, c.lfe, 0, 23)
            assert tracks[ref.key]["pcm_sha256"] == tracks[c.key]["pcm_sha256"], (c, ref)
            fixed_equal[c.key] = ref.key
        elif (
            c.scene in ("noise15", "shared", "event5", "event15")
            and c.rate in (128, 256, 768)
            and c.bands != 23
            and not (c.sparse or c.absent)
        ):
            baseline = tracks[Case(c.scene, c.mode, c.lfe, c.rate, 23).key]
            row = tracks[c.key]
            results = gates.setdefault(f"{c.mode}{'-lfe' if c.lfe else ''}-{c.rate}-b{c.bands}", {})
            results[c.scene] = (
                row["mean_db"] > baseline["mean_db"] and row["minimum_db"] >= baseline["minimum_db"]
            )
    for scenes in gates.values():
        assert set(scenes) in ({"noise15", "shared", "event5"}, {"noise15", "shared", "event15"})
    assert all(routed.values()), [key for key, match in routed.items() if not match]
    return fixed_equal, gates, routed


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("work", type=Path)
    p.add_argument("forge", type=Path)
    p.add_argument("--jobs", type=int, default=4)
    args = p.parse_args()
    work = args.work.resolve()
    FILL.FORGE = args.forge.resolve()
    matrix = cases()
    cache = work / "quality-checked"
    cache.mkdir(exist_ok=True)

    def run(c):
        path = cache / (c.key + ".json")
        with TemporaryDirectory(dir=work) as temp:
            result = score(c, work, Path(temp))
        save(path, result)
        return c.key, result

    with ThreadPoolExecutor(args.jobs) as pool:
        rows = dict(pool.map(run, matrix))
    fixed, gates, routed = compare(matrix, rows)
    save(
        work / "quality.json",
        dict(
            centers_hz=CENTERS.round(6).tolist(),
            fixed_comparisons=fixed,
            routing_steady_equals_fixed_solo=routed,
            candidate_scenes=gates,
            accepted=[k for k, v in gates.items() if all(v.values())],
            tracks=rows,
        ),
    )
    print("通过全部场景的候选", [k for k, v in gates.items() if all(v.values())])
