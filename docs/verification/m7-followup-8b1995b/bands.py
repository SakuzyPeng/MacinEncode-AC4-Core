"""按 ADR-0012 第 7 条比较其他码率、比例因子上限及侧信息写法。"""

import argparse
from concurrent.futures import ThreadPoolExecutor
from dataclasses import replace
from itertools import product
from pathlib import Path
import re
import subprocess
import sys
from tempfile import TemporaryDirectory
from types import SimpleNamespace

import soundfile as sf

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "m7-2-acceptance-26df4ba"))
from audio_quality import CENTERS, measure
from cases import sha
from matrix import Case, MODES
from report import load, write_record
from side import read_frame
from structure import split_frame
from verify import FILL, FIXES, check_dsi, media, sample_table, trace

TRANSITION_PCM = {
    "transition/left.wav": "0e7b62594b4e5fe028a026a9093761d206bb00c2a8ede7646f7ab9397a1ac3f0",
    "transition/right.wav": "b0aee687eba6c218f04f10086023bafd5e17f226d80ce287ddf3ed30871a44c3",
    "transition/low.wav": "a6ca4947e3ea2e9a678c500d52edfbcb89d4cf243ae8c3c50c5f495ebbed8fa0",
}

def comparisons():
    # 每个四元组只改变上限 160、稠密且对象存在的逐帧入口基线的一种设置或组合。
    profiles = [(192, 160, False, False), (1500, 160, False, False),
                (128, 136, False, False), (128, 160, True, False),
                (128, 160, False, True), (128, 160, True, True)]
    for rate, ceiling, sparse, absent in profiles:
        for mode, lfe in product(MODES, (False, True)):
            case = Case("noise15", mode, lfe, rate, interval=1, time=False, reuse=False,
                        sparse=sparse, absent=absent)
            scenes = ["noise15", "shared", "event5" if rate == 128 else "event15"]
            if absent:
                scenes.append("transition")
            yield ceiling, case, scenes


class FrameBudgetError(ValueError):
    """所有比例因子偏移都超过该帧预算。"""


def encode(case, ceiling, encoder, inputs, dest):
    dest.mkdir(parents=True)
    args = [encoder, MODES[case.mode], "--cbr", str(case.kbps),
            "--bands", "auto" if case.automatic else str(case.bands),
            "--iframe-interval", str(case.interval)]
    for flag, enabled in [("--sparse", case.sparse), ("--absent", case.absent),
                          ("--time-diff", case.time), ("--oamd-reuse", case.reuse)]:
        if enabled:
            args.append(flag)
    scene = inputs / case.scene / ("with-low.txt" if case.lfe else "scene.txt")
    run = subprocess.run([*args, scene, dest, str(ceiling)], capture_output=True, text=True)
    if run.returncode:
        message = run.stderr.strip()
        if run.returncode == 1 and re.fullmatch(
            r"frame \d+ needs at least \d+ bytes at every scale factor offset, more than its \d+-byte constant-rate budget", message
        ) and not any(dest.iterdir()):
            raise FrameBudgetError(message)
        raise ValueError(f"{case.key} / {ceiling}: {run.stderr.strip()}")
    if not re.search(rf"dry parameter bands {case.bands}\b", run.stdout):
        raise ValueError(run.stdout)
    return media(dest)


def check(case, ceiling, args):
    with TemporaryDirectory(dir=args.work) as scratch:
        try:
            row = measure_stream(case, ceiling, args, Path(scratch))
        except FrameBudgetError as error:
            row = dict(rejected=str(error))
    return f"{ceiling}/{case.key}", row


def measure_stream(case, ceiling, args, work):
    files = encode(case, ceiling, args.encoder, args.inputs, work / "mac" / case.key)
    raw, entries = FIXES.packets(files)
    dsi, table = sample_table(files[".mp4"].read_bytes(), len(raw))
    assert entries == table
    rate = case.kbps * 1000
    check_dsi(dsi, rate, case.objects)
    assert [len(f) for f in raw] == [
        2 * (k + 1) * rate // 375 - 2 * k * rate // 375 for k in range(len(raw))]
    state = {}
    core_bits = dry_bits = fill_bytes = absent = sparse = 0
    for k, (packet, fields) in enumerate(zip(raw, trace(args.seek, raw, entries, case), strict=True)):
        frame = read_frame(packet, fields, k, case, state, k in entries)
        core_bits += len(frame.core)
        dry_bits += frame.dry.bits
        absent += frame.dry.present.count(False)
        sparse += sum(mask is not None for mask in frame.dry.sparse_masks)
        fill_bytes += split_frame(packet, k, True)[2]
    if case.scene == "transition":
        assert absent > 0
    with TemporaryDirectory(dir=work) as tmp:
        row = measure(case, SimpleNamespace(inputs=args.inputs, work=work), Path(tmp))
    row.update(hashes={ext: sha(path.read_bytes()) for ext, path in files.items()},
               frames=len(raw), entries=len(entries), core_bits=core_bits, dry_bits=dry_bits,
               fill_bytes=fill_bytes, absent_object_frames=absent, sparse_object_frames=sparse)
    return row


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("work", "inputs", "encoder", "seek", "forge"):
        parser.add_argument(name, type=lambda s: Path(s).resolve())
    parser.add_argument("--jobs", type=int, default=4)
    args = parser.parse_args()
    args.work.mkdir(parents=True, exist_ok=True)
    FILL.FORGE = args.forge
    tasks = [(replace(base, scene=scene, bands=bands), ceiling)
             for ceiling, base, scenes in comparisons()
             for scene, bands in product(scenes, (23, 12, 7))]
    input_hashes = load(HERE.parent / "m7-1-b07e7f2/input-hashes.json")
    used_scenes = {case.scene for case, _ in tasks}
    for path, digest in input_hashes.items():
        if Path(path).parts[0] in used_scenes:
            source = args.inputs / path
            if path in TRANSITION_PCM:
                # libsndfile 写 FLOAT WAV 时可在 PEAK 块写入生成时间。
                data, rate = sf.read(source, dtype="float32")
                assert rate == 48000 and sha(data.astype("<f4").tobytes()) == TRANSITION_PCM[path]
            else:
                assert sha(source.read_bytes()) == digest
    with ThreadPoolExecutor(args.jobs) as pool:
        tracks = dict(pool.map(lambda item: check(*item, args), tasks))
    gates = {}
    for ceiling, case, scenes in comparisons():
        for bands in (12, 7):
            deltas = {}
            for scene in scenes:
                def track(b):
                    return tracks[f"{ceiling}/{replace(case, scene=scene, bands=b).key}"]
                row, ref = track(bands), track(23)
                deltas[scene] = None if "rejected" in ref or "rejected" in row else [
                    row["mean_db"] - ref["mean_db"], row["minimum_db"] - ref["minimum_db"]]
            key = f"{ceiling}/{replace(case, bands=bands).key.removeprefix('noise15-')}"
            gates[key] = dict(passes=all(d is not None and d[0] > 0 and d[1] >= 0 for d in deltas.values()),
                              deltas_db=deltas)
    write_record(args.work / "bands.json", dict(centers_hz=CENTERS.tolist(), gates=gates, tracks=tracks))
    print("通过全部比较场景的候选", [k for k, v in gates.items() if v["passes"]])


if __name__ == "__main__":
    main()
