"""用 MP4 同步样本、GPAC 实际输出的片段和两个解码器核对分段与编辑点。"""

import argparse
from bisect import bisect_left, bisect_right
from pathlib import Path
import struct
import subprocess
import sys
from tempfile import TemporaryDirectory
from types import SimpleNamespace
from xml.etree import ElementTree

import numpy as np
import soundfile as sf

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "m7-2-acceptance-26df4ba"))
from matrix import MODES
from cases import sha
from report import write_record
from structure import child, sample_table
from verify import FILL, FIXES, media, trace

RATE, HOP = 48000, 2048
N = 12 * RATE + 37


def edit_window(track):
    moov = child(track, b"moov")
    trak = child(moov, b"trak")
    mdia = child(trak, b"mdia")
    assert all(struct.unpack_from(">I", header, 12)[0] == RATE
               for header in [child(moov, b"mvhd"), child(mdia, b"mdhd")])
    flags, count, samples, delay, rate = struct.unpack(">IIIiI", child(child(trak, b"edts"), b"elst"))
    assert (flags, count, rate) == (0, 1, 1 << 16)
    return delay, samples


def bracket(entries, delay, duration, programme_sample):
    if not 0 <= programme_sample < duration:
        raise ValueError("编辑点必须落在节目半开区间内")
    media_sample = delay + programme_sample
    previous = entries[bisect_right(entries, media_sample // HOP) - 1]
    index = bisect_left(entries, (media_sample + HOP - 1) // HOP)
    following = entries[index] if index < len(entries) else None
    return dict(previous=previous, following=following,
                samples_from_previous=media_sample - previous * HOP,
                samples_to_following=None if following is None else following * HOP - media_sample)


def dash(track, raw, entries, tmp, delay, duration):
    mpd = tmp / "probe.mpd"
    subprocess.run(["MP4Box", "-dash", "1000", "-rap", "-frag-rap", "-profile", "onDemand",
                    "-out", mpd, track], cwd=tmp, check=True, capture_output=True)
    manifest = ElementTree.parse(mpd)
    rep = manifest.find(".//{*}Representation")
    base = tmp / rep.findtext("{*}BaseURL")
    data = base.read_bytes()
    assert edit_window(data)[0] == delay
    offset, end = map(int, rep.find("{*}SegmentBase").attrib["indexRange"].split("-"))
    index = child(data[offset:end + 1], b"sidx")
    version, _, timescale, earliest, first_offset, _, count = struct.unpack_from(">IIIIIHH", index)
    assert (version, timescale, earliest, first_offset) == (0, RATE, 0, 0)
    assert len(index) == 24 + 12 * count
    at = end + 1
    starts, durations = [], []
    k = 0
    for i in range(count):
        size, samples, sap = struct.unpack_from(">III", index, 24 + 12 * i)
        assert size < 2**31 and sap == 0x90000000  # 直接引用、以 SAP type 1 开始、偏移零。
        segment = data[at:at + size]
        at += size
        traf = child(child(segment, b"moof"), b"traf")
        tfdt = child(traf, b"tfdt")
        assert (tfdt[:4], len(tfdt)) in ((bytes(4), 8), (b"\x01\0\0\0", 12))
        start = int.from_bytes(tfdt[4:], "big")
        n, = struct.unpack_from(">I", child(traf, b"trun"), 4)
        assert n and start == k * HOP and k in entries
        payload = raw[k:k + n]
        assert len(payload) == n and child(segment, b"mdat") == b"".join(payload)
        FILL.iclforge(payload, tmp, 2)  # 每个 sidx 引用独立起播，包括末段。
        starts.append(k)
        durations.append(samples)
        k += n
    assert at == len(data) and k == len(raw)
    presented = [max(0, k * HOP - delay) for k in starts]
    assert durations[:-1] == [b - a for a, b in zip(presented, presented[1:])]
    assert sum(durations) == len(raw) * HOP - delay
    return dict(first_frames=starts, programme_samples=presented, sidx_durations=durations,
                indexed_duration=sum(durations), edit_duration=duration,
                interior_error_from_second_grid=[p - i * RATE for i, p in enumerate(presented[1:], 1)])


def forge_objects(frames, tmp):
    FILL.iclforge(frames, tmp, 2)
    return np.fromfile(tmp / "icl.ess", "<f4").reshape(len(frames), 2, HOP).transpose(1, 0, 2).reshape(2, -1)


def check_cuts(files, raw, entries, delay, duration, args, tmp):
    # 第 24 帧请求会顺延，第 48 帧可独立解码。另测两个边界的相邻采样以及节目首尾。
    skipped, exact = (k * HOP - delay for k in (24, 48))
    points = [0, skipped - 1, skipped, skipped + 1, exact - 1, exact, exact + 1, 4 * RATE + 17, duration - 1]
    brackets = {str(p): bracket(entries, delay, duration, p) for p in points}
    assert brackets[str(exact)]["previous"] == brackets[str(exact)]["following"] == 48
    assert brackets[str(skipped)]["following"] == 25 and brackets[str(skipped)]["previous"] < 24
    assert brackets[str(duration - 1)]["following"] is None
    for invalid in (-1, duration):
        try:
            bracket(entries, delay, duration, invalid)
        except ValueError:
            continue
        raise AssertionError(invalid)
    continuous = forge_objects(raw, tmp)
    full = {mode: FIXES.drp_pcm(files[".mp4"], tmp, mode) for mode in ("core", "objects")}
    edits = {}
    packets = b"".join(struct.pack("<I", len(frame)) + frame for frame in raw)
    for p in (skipped + 1, exact, 4 * RATE + 17):
        samples = 4096
        cut = tmp / "cut.mp4"
        cut.write_bytes(subprocess.check_output([args.remux, "1", str(delay + p), str(samples)], input=packets))
        assert edit_window(cut.read_bytes()) == (delay + p, samples)
        assert FIXES.packets({".mp4": cut, ".ac4": files[".ac4"]}) == (raw, entries)
        result = {}
        for mode, pcm in full.items():
            wanted = pcm[p:p + samples]
            assert len(wanted) == samples and np.any(wanted)
            actual = FIXES.drp_pcm(cut, tmp, mode)
            common = min(len(actual), len(wanted))
            changed = np.flatnonzero(np.any(actual[:common] != wanted[:common], axis=1))
            result[mode] = dict(samples=len(actual), matches=np.array_equal(actual, wanted),
                                first_different_in_overlap=int(changed[0]) if len(changed) else None,
                                different_samples_in_overlap=len(changed),
                                reference_sha256=sha(wanted.tobytes()), cut_sha256=sha(actual.tobytes()))
        window = 3361 + p  # ICLForge 的原始对象 PCM 用自身实测延迟。
        wanted = continuous[:, window:window + samples]
        # 从最近的真实入口向前试解，量出这个剪辑窗口需要的历史。
        near = brackets[str(p)]["previous"]
        cold = []
        for entry in reversed(entries[:bisect_right(entries, near)]):
            offset = window - entry * HOP
            stop = (window + samples + HOP - 1) // HOP
            actual = forge_objects(raw[entry:stop], tmp)
            matches = [offset >= 0 and channel[offset:offset + samples].tobytes() == ref.tobytes()
                       for channel, ref in zip(actual, wanted, strict=True)]
            cold.append(dict(frame=entry, offset=offset, lfe=matches[0], object=matches[1]))
            if all(matches):
                break
        assert cold[-1]["lfe"] and cold[-1]["object"], (p, cold)
        edits[str(p)] = dict(drp=result, iclforge=cold)
    return dict(brackets=brackets, cuts=edits, drp_full_samples={k: len(v) for k, v in full.items()})


def run(mode, interval, args, tmp):
    t = np.arange(N) / RATE
    sf.write(tmp / "tone.wav", 0.125 * np.sin(2 * np.pi * 750 * t), RATE, subtype="PCM_16")
    sf.write(tmp / "low.wav", 0.1 * np.sin(2 * np.pi * (RATE / 1024) * t), RATE, subtype="PCM_16")
    scene = tmp / "scene.txt"
    scene.write_text("object tone.wav\nposition -1 1 0\nevent 47137 0 position 1 1 0\nlfe low.wav\n")
    out = tmp / "out"
    out.mkdir()
    subprocess.run([args.encoder, MODES[mode], "--iframe-interval", str(interval), "--time-diff",
                    "--oamd-reuse", scene, out, "160"], check=True, capture_output=True)
    files = media(out)
    raw, entries = FIXES.packets(files)
    delay, duration = edit_window(files[".mp4"].read_bytes())
    assert (delay, duration) == (3392, N)
    _, sync = sample_table(files[".mp4"].read_bytes(), len(raw))
    assert entries == sync and entries[:2] == [0, 1] and 24 not in entries and 25 in entries
    trace(args.seek, raw, entries, SimpleNamespace(objects=1, lfe=True))
    return dict(frames=len(raw), entries=entries, source_sha256=sha(files[".mp4"].read_bytes()),
                second_grid={str(p): bracket(entries, delay, duration, p) for p in range(RATE, duration, RATE)},
                dash=dash(files[".mp4"], raw, entries, tmp, delay, duration),
                **check_cuts(files, raw, entries, delay, duration, args, tmp))


def main():
    p = argparse.ArgumentParser(description=__doc__)
    for name in ("work", "encoder", "seek", "forge", "remux"):
        p.add_argument(name, type=lambda s: Path(s).resolve())
    args = p.parse_args()
    args.work.mkdir(parents=True, exist_ok=True)
    FILL.FORGE = args.forge
    rows = {}
    for mode in MODES:
        for interval in (1, 24):
            with TemporaryDirectory(dir=args.work) as wd:
                rows[f"{mode}-n{interval}"] = run(mode, interval, args, Path(wd))
    write_record(args.work / "timing.json", rows)


if __name__ == "__main__":
    main()
