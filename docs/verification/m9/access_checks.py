"""M9 依赖帧和实解定位。核对 MP4 同步表、伪入口、位置更新、冷启到片尾的实际预卷。"""

import argparse
import struct
import subprocess
from pathlib import Path
from tempfile import TemporaryDirectory

import numpy as np
from audit import packets, pcm, save
from materials import RATE, Voice, materialize
from measure import Tools, encode_both
from readback import FILL, sample_table
from selection import details

HOP = 2048
SAMPLES = 23 * HOP + 127


def sources(width):
    rng = np.random.Generator(np.random.PCG64([0xC014D, width]))
    t = np.arange(SAMPLES) / RATE

    def signal(hz):
        x = 0.01 * np.sin(2 * np.pi * hz * t) + 0.002 * rng.standard_normal(len(t))
        return x.astype("<f4")

    return [
        Voice(signal(2625), (0, 1, 0)),
        Voice(signal(2812.5), (0, 1, 0)),
        Voice(signal(3750), (-1, 1, 1), ((4 * HOP + 1, (-1, -1, 1)), (9 * HOP + 17, (-1, -1, 0)))),
        Voice(signal(4687.5), (-1, 0, 0)),
        Voice(signal(5625), (1, -1, 0)),
    ]


def invalid(probe, packet, claim):
    raw = struct.pack("<BI", claim, len(packet)) + packet
    r = subprocess.run([probe], input=raw, capture_output=True, check=False)
    assert r.returncode == 1 and r.stderr.startswith(b"frame 0: "), (r.returncode, r.stderr[:150])
    return r.stderr.decode().strip()


def negative(probe, files, raw, entries):
    # 移动恰落在请求 I 帧后 1 或 17 个采样。需要前值，实际入口各顺延一帧。
    assert entries == [0, 1, 6, 11, 15, 20], entries
    result = {"without_history": invalid(probe, raw[5], 0), "false_claim": invalid(probe, raw[5], 1)}
    bad = bytearray(raw[5])
    # 固定 CBR TOC、动态核心、对象少于 16 时的 b_iframe_global 与 b_audio_ndot。
    for bit in (21, 84):
        mask = 128 >> (bit % 8)
        assert not (bad[bit // 8] & mask)
        bad[bit // 8] |= mask
    result["false_signalling"] = invalid(probe, bytes(bad), 1)
    box = bytearray(files[".mp4"].read_bytes())
    position = box.index(b"stss") + 12 + 4 * entries.index(6)
    assert struct.unpack_from(">I", box, position)[0] == 7
    struct.pack_into(">I", box, position, 6)
    _, changed = sample_table(box, len(raw))
    assert changed == [0, 1, 5, 11, 15, 20]
    result["false_stss"] = invalid(probe, raw[5], int(5 in changed))
    return result


def drp(path, tmp, mode, frames):
    samples, status = FILL.drp_pcm(path, tmp, "ajoc", mode)
    assert status["eos"] and status["crc_report_no"] and not status["error_lines"]
    assert samples.shape == ((frames + 2) * HOP, 6), (mode, frames, samples.shape)
    return samples.T


def differences(ref, cold, k, start, delay):
    actual = cold[:, start + delay - k * HOP : SAMPLES + delay - k * HOP]
    expected = ref[:, start + delay : SAMPLES + delay]
    assert actual.shape == expected.shape and actual.shape[1] == SAMPLES - start
    different = np.flatnonzero((actual != expected).any(axis=0))
    peak = float(abs(actual.astype(float) - expected).max())
    return {
        "silent": not bool(actual.any()),
        "nonidentical": len(different),
        "last": int(different[-1]) if len(different) else -1,
        "peak": peak,
    }


def check(tools, root, width, aspx):
    # 11 路用显式保留等级 4，便于在 DRP 显式模式测量有声预卷。默认等级的静音结果另列。
    flags = [
        "--core-channels",
        str(width),
        "--cbr",
        "768",
        "--bands",
        "7",
        "--sparse",
        "--absent",
        "--two-points",
        "--time-diff",
        "--oamd-reuse",
        "--iframe-interval",
        "5",
        "--smoothing",
        "3",
        "--adaptive-downmix",
        "--refine-with-fill",
    ]
    if aspx:
        flags += ["--aspx", "--decorrelators", "1"]
    if width == 11:
        flags += ["--md-compat", "4"]
    voices = sources(width)
    with TemporaryDirectory(dir=root) as folder:
        tmp = Path(folder)
        path = materialize(tmp / "input", voices)
        log, files = encode_both(tools, path, tmp, [*flags, "--estimate-quality"])
        assert files, log
        row, _, _ = details(tools, tmp, voices, " ".join(flags), log, files)
        raw = FILL.raw_packets(files[".ac4"].read_bytes())
        entries = row["entries"]
        row["negatives"] = negative(tools.probe, files, raw, entries)
        continuous = {}
        for mode, count in [("core", width), ("objects", len(voices))]:
            continuous["icl_" + mode] = pcm(tmp / "decoded", count, len(raw), mode)
            continuous["drp_" + mode] = drp(files[".ac4"], tmp, mode, len(raw))
        assert all(ref.any() for ref in continuous.values())
        rows = []
        for k in entries:
            start = max(0, (k - 1) * HOP)
            clip = raw[k:]
            prefix = tmp / "suffix"
            packets(tools.probe, clip, [j - k for j in entries if j >= k], prefix)
            sync = tmp / "suffix.ac4"
            sync.write_bytes(b"".join(map(FILL.sync, clip)))
            record = {"frame": k, "start": start, "suffix": {}, "preroll": {}}
            rows.append(record)
            for mode, count in [("core", width), ("objects", len(voices))]:
                for tool, cold, delay in [
                    ("icl", pcm(prefix, count, len(clip), mode), 3361),
                    ("drp", drp(sync, tmp, mode, len(clip)), 3392),
                ]:
                    name = tool + "_" + mode
                    record["suffix"][name] = differences(continuous[name], cold, k, start, delay)
                    status = record["suffix"][name]
                    # 已知 DRP 的显式对象模式可能需要下一个 I 帧才能恢复输出。单列失败，不用静音通过预卷检查。
                    if status["silent"]:
                        assert name == "drp_objects" and k == entries[-1] and status["last"] >= 0, (
                            k,
                            name,
                            status,
                        )
                    if k == 0:
                        assert status["last"] == -1
                    first = next(r for r in reversed(rows) if r["start"] + r["suffix"][name]["last"] < start)
                    assert not first["suffix"][name]["silent"]
                    record["preroll"][name] = k - first["frame"]
        row["actual"] = rows
    return row


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    for name in ("encoder", "linux", "probe", "cold", "work", "output"):
        p.add_argument(name, type=lambda x: Path(x).resolve())
    a = p.parse_args()
    tools = Tools(a.encoder, a.linux, a.probe, a.cold)
    results = {}
    for n in (5, 7, 9, 11):
        for mode in ("simple", "aspx"):
            key = f"{n}/{mode}"
            results[key] = check(tools, a.work, n, mode == "aspx")
            print(key, results[key]["negatives"], flush=True)
    save(a.output, results)
