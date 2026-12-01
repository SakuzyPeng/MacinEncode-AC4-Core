"""复跑 M7-2 修正后的固定量化对照、CBR 入口和两平台封装。"""

import argparse
import hashlib
import json
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory
from types import SimpleNamespace

import numpy as np

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "m7-1-b07e7f2"))
from access import FILL, trace


def encode(exe, flags, scene, out):
    out.mkdir()
    subprocess.run([exe, *flags, scene, out, "160"], check=True, capture_output=True)
    return {ext: out / scene.with_suffix(ext).name for ext in (".ac4", ".mp4")}


def packets(media):
    raw = FILL.raw_packets(media[".ac4"].read_bytes())
    mp4 = media[".mp4"].read_bytes()
    dump = subprocess.check_output([
        "ffprobe", "-v", "error", "-ignore_editlist", "1", "-select_streams", "a:0",
        "-show_packets", "-show_entries", "packet=pos,size,flags", "-of", "json", media[".mp4"],
    ])
    entries = []
    for k, (frame, packet) in enumerate(zip(raw, json.loads(dump)["packets"], strict=True)):
        at, size = int(packet["pos"]), int(packet["size"])
        assert mp4[at : at + size] == frame
        if "K" in packet["flags"]:
            entries.append(k)
    assert entries and entries[0] == 0
    return raw, entries


def forge_pcm(raw, tmp, objects):
    FILL.iclforge(raw, tmp, objects)
    return tuple((tmp / f"icl.{name}").read_bytes() for name in ("ess", "mix"))


def drp_pcm(path, tmp, mode):
    pcm, status = FILL.drp_pcm(path, tmp, "ajoc", mode)
    assert status["eos"] and status["crc_report_no"] and not status["error_lines"]
    return pcm


def check(args, tmp, key, scene, core, objects, lfe=False, sparse=False, cbr=False):
    absolute_flags = [core, "--bands", "1" if sparse else "23"]
    flags = absolute_flags.copy()
    if cbr:
        flags.extend(["--cbr", "128"])
    flags.extend(["--iframe-interval", "24", "--time-diff", "--oamd-reuse"])
    if sparse:
        flags.append("--sparse")
    media = encode(args.encoder, flags, scene, tmp / (key + "-linked"))
    if args.second_encoder:
        other = encode(args.second_encoder, flags, scene, tmp / (key + "-other"))
        assert all(path.read_bytes() == other[ext].read_bytes() for ext, path in media.items())
    raw, entries = packets(media)
    trace(args.seek, raw, entries, SimpleNamespace(lfe=lfe, objects=objects))
    row = dict(frames=len(raw), entries=entries,
               sha256={ext: hashlib.sha256(path.read_bytes()).hexdigest() for ext, path in media.items()})
    spans = list(zip(entries, entries[1:] + [len(raw)], strict=True))
    if cbr:
        for start, stop in spans:
            forge_pcm(raw[start:stop], tmp, objects + lfe)
        assert [len(f) for f in raw] == [
            256000 * (k + 1) // 375 - 256000 * k // 375 for k in range(len(raw))
        ]
        return row

    ref = encode(args.encoder, absolute_flags, scene, tmp / (key + "-absolute"))
    absolute, absolute_entries = packets(ref)
    assert set(entries) <= set(absolute_entries)
    for ext in media:
        for mode in ("core", "objects"):
            assert np.array_equal(drp_pcm(media[ext], tmp, mode), drp_pcm(ref[ext], tmp, mode)), (key, ext, mode)
    for start, stop in spans:
        assert forge_pcm(raw[start:stop], tmp, objects + lfe) == forge_pcm(
            absolute[start:stop], tmp, objects + lfe
        ), (key, start)
    assert forge_pcm(raw, tmp, objects + lfe) == forge_pcm(absolute, tmp, objects + lfe), key
    if sparse:
        dense = encode(args.encoder, flags[:-1], scene, tmp / (key + "-dense"))
        dense_raw, _ = packets(dense)
        assert sum(map(len, raw)) < sum(map(len, dense_raw))
        row["dense_raw_bytes"], row["sparse_raw_bytes"] = sum(map(len, dense_raw)), sum(map(len, raw))
    return row


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("encoder", "inputs", "seek", "forge", "work"):
        parser.add_argument(name, type=lambda s: Path(s).resolve())
    parser.add_argument("--second-encoder", type=lambda s: Path(s).resolve())
    args = parser.parse_args()
    FILL.FORGE = args.forge
    rows = {}
    with TemporaryDirectory(dir=args.work) as folder:
        tmp = Path(folder)
        for name, mode in [("simple", "--dynamic-core"), ("aspx", "--aspx")]:
            for lfe in (False, True):
                key = "event5-" + name + ("-lfe" if lfe else "")
                scene = args.inputs / "event5" / ("with-low.txt" if lfe else "scene.txt")
                rows[key] = check(args, tmp, key, scene, mode, 5, lfe=lfe)
            key = "event5-" + name + "-128"
            rows[key] = check(args, tmp, key, args.inputs / "event5/scene.txt", mode, 5, cbr=True)
        rows["anchors-1"] = check(args, tmp, "anchors-1", args.inputs / "anchors/scene.txt",
                                  "--dynamic-core", 5, sparse=True)
        scene = tmp / "aba.txt"
        scene.write_text(
            f"object {args.inputs / 'anchors/anchor-0.wav'}\nposition -1 1 0\ngain -6\n"
            "event 12416 0 position 1 1 0\nevent 12416 0 gain -12\n"
            "event 12672 0 position -1 1 0\nevent 12672 0 gain -6\n", encoding="utf-8"
        )
        rows["aba"] = check(args, tmp, "aba", scene, "--dynamic-core", 1)
    print(json.dumps(dict(compared_encoders=2 if args.second_encoder else 1, cases=rows), indent=2))


if __name__ == "__main__":
    main()
