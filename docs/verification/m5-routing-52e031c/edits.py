"""用同一组 raw 帧，比较由 DRP 执行编辑和渲染后截取节目。"""

import argparse
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
import re
import subprocess
from tempfile import TemporaryDirectory

import numpy as np

from common import (DELAY, HOP, MANIFEST, OBJECT_COUNTS, demux, difference, packed, pcm_hash,
                    preroll, program, read_track, render, save, write_sync)


def channel_stats(pcm):
    rows = {}
    for name, values in zip(("L", "R", "C", "LFE", "Ls", "Rs"), pcm.T, strict=True):
        nz = np.flatnonzero(values)
        if len(nz):
            rows[name] = dict(nonzero=int(len(nz)), extent=[int(nz[0]), int(nz[-1]) + 1],
                              peak=int(np.abs(values.astype("int32")).max()))
    return rows


def oar_start(path):
    log = path.read_text()
    first = log.index("dlboar: transform in_ch=")
    blocks, offsets = [], []
    for line in log.splitlines():
        offset = re.search(r"dlboar: index=\d+, size=\d+, offset=(\d+), offset_aligned=(\d+)", line)
        if offset:
            assert offset[1] == offset[2]
            offsets.append(int(offset[2]))
        block = re.search(r"dlboar: transform in_ch=21, out_ch=6, block_size=(\d+), md_count=(\d+)", line)
        if block:
            size = int(block[1])
            assert len(offsets) == int(block[2]) and all(off < size for off in offsets)
            blocks.append(dict(samples=size, metadata_offsets=offsets))
            offsets = []
            if len(blocks) == 3:
                break
    assert len(blocks) == 3
    return dict(empty_buffers_clipped_before_oar=log[:first].count("no data after clipping to segment"),
                first_blocks=blocks)


def measure(source, muxer, row, tmp):
    stem, packets, n = read_track(source, row)
    scene = row["scene"]
    objects = OBJECT_COUNTS.get(scene, 1)
    result = dict(scene=scene, codec=row["mode"], ceiling=row["ceiling"], samples=n, variants=[])
    warm_sync = write_sync(tmp / "warm.ac4", preroll(packets, 2))
    warm = {m: program(warm_sync, tmp, m, len(packets), 2, n) for m in ("core", "objects")}
    for lead in (0, 1, 2):
        frames = preroll(packets, lead)
        sync = write_sync(tmp / "reference.ac4", frames)
        trace = tmp / "drp.log" if scene == "300Hz-even" else None
        continuous = {m: program(sync, tmp, m, len(packets), lead, n,
                                 log_path=trace if m == "objects" else None) for m in warm}
        if trace is not None:
            result.setdefault("sync_oar_start", []).append(oar_start(trace))
        start = DELAY + lead * HOP
        # 比较整个媒体、只呈现节目两种编辑，另让一帧预卷进入呈现窗口后在 PCM 域去掉它。
        edits = [("full-media", 0, len(frames) * HOP), ("program", start, n)]
        if lead == 1:
            edits.append(("with-one-frame", start - HOP, n + HOP))
        for name, media_time, duration in edits:
            path = tmp / "edit.mp4"
            track = subprocess.check_output([muxer, str(objects), str(media_time), str(duration)],
                                            input=packed(frames))
            if name == "program" and lead == 0:
                assert track == stem.with_suffix(".mp4").read_bytes()
            path.write_bytes(track)
            assert frames == demux(path, track)
            item = dict(lead_frames=lead, edit=name, media_time=media_time, duration=duration)
            for mode in warm:
                log_path = trace if mode == "objects" else None
                pcm = render(path, tmp, mode, duration, log_path=log_path)
                offset = start - media_time
                presented = pcm[offset:offset + n]
                entry = dict(vs_sync=difference(presented, continuous[mode]),
                             vs_two_frames=difference(presented, warm[mode]))
                if scene == "300Hz-even" and mode == "objects":
                    entry["oar_start"] = oar_start(log_path)
                    entry["channel_stats"] = channel_stats(presented)
                    entry["channel_error_vs_two_frames"] = channel_stats(
                        presented.astype("int32") - warm[mode])
                item[mode] = entry
            result["variants"].append(item)
    result["reference_pcm16le_sha256"] = {mode: pcm_hash(pcm) for mode, pcm in warm.items()}
    return result


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("streams", type=Path)
    parser.add_argument("remux", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("--jobs", type=int, default=3)
    args = parser.parse_args()
    rows = [r for r in MANIFEST if r["ceiling"] == 160
            and r["scene"] in ("300Hz-even", "pink20-250", "gaussian", "anchors-lfe")]
    assert len(rows) == 8

    def run(row):
        with TemporaryDirectory(dir=args.output.resolve().parent) as tmp:
            return measure(args.streams.resolve(), args.remux.resolve(), row, Path(tmp))

    with ThreadPoolExecutor(max_workers=args.jobs) as pool:
        results = list(pool.map(run, rows))
    save(args.output, results)
