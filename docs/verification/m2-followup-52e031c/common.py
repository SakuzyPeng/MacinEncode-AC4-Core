"""M2 实解复核。沿用已登记的独立 AC41/MP4 读取器和 DRP 播放设置。"""

from pathlib import Path
import re
import struct
import subprocess
import sys

import numpy as np
import soundfile as sf

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "m6-acceptance-863bd0f"))
from structure import Bits, FILL, demux, sample_table
from replay import save, sha

sys.path.insert(0, str(HERE.parents[2] / "tools"))
from check_m2_short_timing import DELAY, HOP, decode

FORGE_DELAY = 3361


def packed(bits):
    bits += "0" * (-len(bits) % 8)
    return int(bits, 2).to_bytes(len(bits) // 8, "big")


def encode(encoder, folder, name, channels, metadata, cap=160):
    assert len(channels) == len(metadata)
    scene = ["ramps r"]
    for i, (samples, lines) in enumerate(zip(channels, metadata, strict=True)):
        wav = folder / f"{name}-{i}.wav"
        sf.write(wav, samples, 48000, subtype="PCM_16")
        scene.extend([f"object {wav.name}", *lines])
    path = folder / f"{name}.txt"
    path.write_text("\n".join(scene) + "\n")
    run = subprocess.run([encoder, path, folder, str(cap)], capture_output=True, text=True)
    assert run.returncode == 0, run.stderr
    mp4 = path.with_suffix(".mp4")
    raw = FILL.raw_packets(path.with_suffix(".ac4").read_bytes())
    assert raw == demux(mp4, mp4.read_bytes())
    return path, raw


def render(drp, media, mode):
    wav = media.parent / "render.wav"
    pcm = decode(drp, media, wav, mode)
    wav.unlink()
    return pcm


def forge(probe, folder, frames, objects):
    packet_file = folder / "frames.bin"
    packet_file.write_bytes(b"".join(struct.pack("<I", len(raw)) + raw for raw in frames))
    prefix = folder / "forge"
    proc = subprocess.run([probe, packet_file, prefix, str(objects)], capture_output=True, text=True, timeout=60)
    proc.check_returncode()
    log = proc.stdout
    assert re.fullmatch(rf"{len(frames)} frames, latency \d+\s*", log), log

    def pcm(suffix, channels):
        data = np.fromfile(prefix.with_suffix(suffix), dtype="<f4")
        assert np.isfinite(data).all()
        return data.reshape(len(frames), channels, HOP).transpose(0, 2, 1).reshape(-1, channels)

    def rows(suffix):
        return [line.split() for line in prefix.with_suffix(suffix).read_text().splitlines()]

    return pcm(".ess", objects), pcm(".mix", 6), rows(".events"), rows(".positions")
