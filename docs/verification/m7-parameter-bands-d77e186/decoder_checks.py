"""在仓库根目录复核 ADR-0012 的 24 组探针输出与随机访问负例。

python3 docs/verification/m7-parameter-bands-d77e186/decoder_checks.py INPUTS STREAMS FORGE_PROBE SEEK

INPUTS 和 STREAMS 分别为 probe.py measure 的输入和输出目录。DRP、ffprobe 从 PATH 读取，
两个 ICLForge 驱动的源码和构建信息见 ../m6-acceptance-863bd0f/README.md。JSON 写到标准输出。
"""

import argparse
import json
from pathlib import Path
import struct
import subprocess
import sys
from tempfile import TemporaryDirectory

import numpy as np
import soundfile as sf

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
sys.path.insert(0, str(HERE.parent / "m6-acceptance-863bd0f"))
from replay import load_module, sha
from structure import FILL, demux, sample_table, split_frame

SAMPLES = 196608
OBJECT_START = 3361  # ADR-0010 的 ICLForge 全带对象节目窗口


def syntax_trace(seek, frames):
    # 本对照的所有样本在 TOC 和 MP4 中都标为入口。M5 驱动在每个入口新建解析器。
    packets = b"".join(struct.pack("<BI", 1, len(raw)) + raw for raw in frames)
    result = subprocess.run([seek], input=packets, capture_output=True, check=True)
    fields = result.stdout.decode().splitlines()
    assert sum(line.startswith("H ") for line in fields) == len(frames)
    return fields


def false_entry(frames, seek, k):
    """在登记的五锚点粉噪流中仅将第 k 帧的首行改为引用前帧。"""
    huffman = load_module("huffman", ROOT / "tools/check_ajoc_huffman.py")
    arrays = huffman.parse_arrays(huffman.attachment_source(ROOT / "spec"))

    def word(book, index):
        name = f"AJOC_HCB_DRY_FINE_{book}"
        return format(arrays[name + "_CW"][index], f"0{arrays[name + '_LEN'][index]}b")

    # 23 带、细量化。每个锚点独占一列，传输矩阵的对角行为索引 60，其余行为 50。
    rows = [word("F0", 60 if obj == ch else 50) + word("DF", 0) * 22
            for obj in range(5) for ch in range(5)]
    ctrl = "0000" + "11111" + "01" + "0" * 11 + "00000" * 5
    dense = ctrl + "1" + "".join(rows)
    offsets = [int(line.split()[1]) for line in syntax_trace(seek, frames)
               if line.endswith(" b_oamd_extension_present")]
    assert len(offsets) == len(frames)
    for n in (k - 1, k):
        assert "".join(f"{b:08b}" for b in frames[n]).startswith(dense, offsets[n])

    prefix, toc, substreams, _ = FILL.split(frames[k], "simple", k)
    sub = substreams[0]
    size_field = int.from_bytes(sub[:2], "big")
    assert size_field & 1 == 0
    audio_end = 2 + (size_field >> 1)
    audio = "".join(f"{b:08b}" for b in sub[2:audio_end])
    start = offsets[k] - (len(toc) + 2) * 8
    explicit = ctrl + "0" + "1" + word("DT", 100) * 23 + "".join("0" + row for row in rows[1:])
    audio = audio[:start] + explicit + audio[start + len(dense):]
    audio += "0" * (-len(audio) % 8)
    data = int(audio, 2).to_bytes(len(audio) // 8, "big")
    substreams[0] = (len(data) << 1).to_bytes(2, "big") + data + sub[audio_end:]
    raw = FILL.make_toc(prefix, list(map(len, substreams))) + b"".join(substreams)
    assert len(raw) <= len(frames[k])
    return raw.ljust(len(frames[k]), b"\0")


def check_access(frames, original, seek, work, *, source="noise5-simple-128-b23"):
    k = 8
    changed = frames.copy()
    changed[k] = false_entry(frames, seek, k)
    syntax_trace(seek, changed)
    continuous = FILL.iclforge(changed, work, 5)["essence_f32le_sha256"]
    assert continuous == original
    cold = FILL.iclforge(frames[k:], work, 5)

    packets = work / "cold.bin"
    packets.write_bytes(b"".join(struct.pack("<I", len(raw)) + raw for raw in changed[k:]))
    refused = subprocess.run([FILL.FORGE, packets, work / "cold", "5"], capture_output=True, text=True)
    assert refused.returncode == 5 and refused.stderr.startswith("0 ")
    assert "differential in time from no data point" in refused.stderr
    return dict(source=source, frame=k, syntax_frames=len(frames),
                continuous_pcm_sha256=continuous, original_cold_frames=cold["frames"],
                original_cold_pcm_sha256=cold["essence_f32le_sha256"], cold_error=refused.stderr.strip())


def verify(inputs, streams, forge, seek):
    FILL.FORGE = forge
    waves = [sf.read(inputs / f"pink-{i}.wav") for i in range(15)]
    assert all(rate == 48000 and pcm.shape == (SAMPLES,) for pcm, rate in waves)
    references = np.stack([pcm for pcm, _ in waves])
    records = json.loads((HERE / "results.json").read_text())["records"]
    tracks, frames_checked, cold_entries, access = [], 0, 0, None
    with TemporaryDirectory(prefix="m7-decode-") as scratch:
        work = Path(scratch)
        for row in records:
            scene, kbps, bands = (row[key] for key in ("scene", "kbps", "bands"))
            objects = {"noise15": 15, "noise5": 5}[scene]
            stem = f"{scene}-simple-{kbps}-b{bands}"
            ac4 = streams / (stem + ".ac4")
            mp4 = streams / (stem + ".mp4")
            sync, iso = ac4.read_bytes(), mp4.read_bytes()
            assert (sha(sync), sha(iso)) == (row["sync_sha256"], row["mp4_sha256"])
            frames = FILL.raw_packets(sync)
            assert len(frames) == row["frames"] == 98 and demux(mp4, iso) == frames
            _, entries = sample_table(iso, len(frames))
            assert entries == list(range(len(frames)))
            for k, raw in enumerate(frames):
                _, (audio, presentation), _, independent = split_frame(raw, k, cbr=True)
                assert independent
                size = int.from_bytes(audio[:2], "big")
                assert size & 1 == 0
                assert len(audio) - 2 - (size >> 1) == row["mean_bytes"]["audio_metadata"] == 2
                assert len(presentation) == row["mean_bytes"]["other_substreams"] == 3
            for mode in ("core", "objects"):
                pcm, status = FILL.drp_pcm(ac4, work, "simple", mode)
                assert status["eos"] and status["crc_report_no"] and not status["error_lines"]
                assert len(pcm) == (len(frames) + 2) * 2048

            decoded = FILL.iclforge(frames, work, objects)
            pcm = np.fromfile(work / "icl.ess", dtype="<f4").reshape(len(frames), objects, 2048)
            pcm = pcm.transpose(1, 0, 2).reshape(objects, -1)[:, OBJECT_START:OBJECT_START + SAMPLES]
            ref = references[:objects]
            snr = 10 * np.log10(np.sum(ref**2, axis=1) / np.sum((pcm - ref)**2, axis=1))
            tracks.append(dict(scene=scene, kbps=kbps, bands=bands, object_snr_db=snr.round(5).tolist(),
                               mean_db=round(float(snr.mean()), 5), min_db=round(float(snr.min()), 5)))
            for start, stop in zip(entries, entries[1:] + [len(frames)], strict=True):
                # 驱动每次调用都新建 Decoder，并检查每一帧的对象数、采样数和 concealment。
                FILL.iclforge(frames[start:stop], work, objects)
            cold_entries += len(entries)
            if (scene, kbps, bands) == ("noise5", 128, 23):
                access = check_access(frames, decoded["essence_f32le_sha256"], seek, work)
            frames_checked += len(frames)
    assert access is not None and len(tracks) == 24 and frames_checked == cold_entries == 2352
    return dict(forge_probe_sha256=sha(forge.read_bytes()), seek_sha256=sha(seek.read_bytes()),
                matched_mp4_samples=frames_checked, decoded_access_points=cold_entries, object_pcm_start=OBJECT_START,
                program_samples=SAMPLES, tracks=tracks, random_access_control=access)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    for arg in ("inputs", "streams", "forge_probe", "seek"):
        parser.add_argument(arg, type=Path)
    args = parser.parse_args()
    report = verify(args.inputs.resolve(), args.streams.resolve(), args.forge_probe.resolve(), args.seek.resolve())
    print(json.dumps(report, ensure_ascii=False, indent=1, allow_nan=False))
