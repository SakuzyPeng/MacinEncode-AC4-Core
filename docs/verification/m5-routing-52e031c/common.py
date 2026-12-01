"""M5 登记样本、同步帧预卷和 DRP 的实际播放配置。"""

import json
import os
from pathlib import Path
import re
import struct
import subprocess
import sys

import numpy as np
import soundfile as sf

HERE = Path(__file__).resolve().parent
VERIFICATION = HERE.parent
sys.path.insert(0, str(VERIFICATION / "m6-acceptance-863bd0f"))
from structure import FILL, child, demux, split_frame
from replay import sha
from check_m2_short_timing import DRP_OPTIONS

HOP = 2048
DELAY = 3392
CHANNELS = {"2.0": 2, "3.1": 4, "5.1": 6, "7.1": 8}
DRP_MODES = {
    "core": (True, "5.1"), "objects": (False, "objects"),
    "full-5.1": (False, "5.1"), "full-5.1.2": (False, "5.1.2"),
    "core-objects": (True, "objects"),
}
MANIFEST = json.loads((VERIFICATION / "m5-acceptance-66e08f5/streams.json").read_text())["outputs"]
SILENT_FULLBAND = {"60Hz", "100Hz", "200Hz", "pink20-250", "300Hz-even", "gaussian"}
OBJECT_COUNTS = {"anchors-lfe": 5, "anchors-muted": 5, "panned-45-pair-lfe": 2, "event15-lfe": 15}


def read_track(directory, row):
    stem = directory / f"{row['mode']}-{row['ceiling']}" / row["scene"]
    sync = stem.with_suffix(".ac4").read_bytes()
    path = stem.with_suffix(".mp4")
    mp4 = path.read_bytes()
    assert (sha(sync), sha(mp4)) == (row["ac41_sha256"], row["mp4_sha256"]), stem
    packets = FILL.raw_packets(sync)
    assert len(packets) == row["frames"] and packets == demux(path, mp4), stem
    edit = mp4
    for tag in (b"moov", b"trak", b"edts", b"elst"):
        edit = child(edit, tag)
    flags, count, samples, delay, rate = struct.unpack(">IIIiI", edit)
    assert (flags, count, delay, rate) == (0, 1, DELAY, 1 << 16)
    return stem, packets, samples


def preroll(packets, count):
    # 这些已登记场景在末尾回到初始位置。末帧为同拓扑的静音 I 帧。
    for k in (0, len(packets) - 1):
        assert split_frame(packets[k], k, False)[3]
    frames = []
    for k, packet in enumerate([packets[-1]] * count + packets):
        assert k < 1024
        word = (int.from_bytes(packet[:2], "big") & 0xc00f) | (k << 4)
        frames.append(word.to_bytes(2, "big") + packet[2:])
    return frames


def write_sync(path, packets):
    path.write_bytes(b"".join(FILL.sync(p) for p in packets))
    return path


def packed(packets):
    return b"".join(struct.pack("<I", len(p)) + p for p in packets)


class DecoderOpenError(RuntimeError):
    """DRP 明确拒绝按请求的组合打开解码器。"""


def render(path, tmp, mode, expected_samples, layout="5.1", downmix="lo/ro", log_path=None):
    core, complexity = DRP_MODES[mode]
    options = list(DRP_OPTIONS)
    options[options.index("--out-ch-config") + 1] = layout
    wav = tmp / "render.wav"
    wav.unlink(missing_ok=True)
    result = subprocess.run(
        ["drp", *options, "--ac4dec-ajoc-core-enabled", str(core).lower(),
         "--ac4dec-out-cplx-level", complexity, "--ac4dec-dmx-mode", downmix,
         "--oar-bass-ext-mode", "off", "--audio-out-file", wav, path],
        cwd=tmp, stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=60,
        env=None if log_path is None else dict(os.environ, GST_DEBUG_NO_COLOR="1",
                                               GST_DEBUG="qtdemux:5,audiodecoder:6,dlboar:6"),
    )
    log = result.stdout + result.stderr
    if log_path is not None:
        log_path.write_text(log)
    if result.returncode and "decoder_open: decoder open failed" in log:
        raise DecoderOpenError(f"{layout} {mode} {downmix}")
    if (result.returncode or "EoS detected" not in log or not re.search(r"CRC errors\s*:\s*No\b", log)
            or re.search(r"\[ERROR\]|failed to parse|parsing error", log, re.I)):
        raise RuntimeError((path.name, mode, layout, log[-2000:]))
    pcm, rate = sf.read(wav, dtype="int16", always_2d=True)
    assert rate == 48000 and sf.info(wav).subtype == "PCM_16"
    assert pcm.shape == (expected_samples, CHANNELS[layout]), (path, mode, layout, pcm.shape)
    return pcm


def program(path, tmp, mode, frame_count, lead, samples, layout="5.1", **options):
    raw = render(path, tmp, mode, (frame_count + lead + 2) * HOP, layout, **options)
    start = DELAY + lead * HOP
    window = raw[start:start + samples]
    assert len(window) == samples
    return window


def difference(actual, reference):
    assert actual.shape == reference.shape
    delta = actual.astype("int32") - reference.astype("int32")
    indices = np.flatnonzero(np.any(delta != 0, axis=1))
    return dict(values=int(np.count_nonzero(delta)),
                extent=[int(indices[0]), int(indices[-1]) + 1] if len(indices) else [],
                peak=int(np.abs(delta).max()))


def pcm_hash(values):
    return sha(values.astype("<i2", copy=False).tobytes())


def save(path, value):
    path.write_text(json.dumps(value, indent=2, ensure_ascii=False, allow_nan=False) + "\n")
