"""短片只给已编码的 AC41 前置静音帧，用完整渲染后的 5.1 PCM 核对节目窗口。"""

import argparse
from pathlib import Path
from tempfile import TemporaryDirectory

import numpy as np

from common import Bits, DELAY, FILL, HOP, encode, render, save, sha


def streams():
    for pos in (0, 2047, 2048):
        mono = np.zeros(2049, dtype="<i2")
        mono[pos] = 26213
        yield f"pulse-{pos}", [mono], 160
    rng = np.random.Generator(np.random.PCG64(20261130))
    for length in (2048, 2049, 2079, 2080):
        # 左右输入独立，有非零首尾，便于检出错移、漏采样和错路由。
        pair = rng.integers(-3072, 3073, size=(2, length), dtype=np.int16)
        pair[:, 0], pair[:, -1] = (10000, -12000), (-16384, 8192)
        for cap in (136, 160):
            yield f"pair-{length}-{cap}", pair, cap


def prefixed(silence, frames, count):
    # TS103190-1:v1.4.1:4.3.3.2.2。每份短片从 0 计数，只改原帧计数，重算同步 CRC。
    wrapped = []
    for k, frame in enumerate([silence] * count + frames):
        header = int.from_bytes(frame[:2], "big")
        raw = ((header & 0xc00f) | (k << 4)).to_bytes(2, "big") + frame[2:]
        wrapped.append(FILL.sync(raw))
    stream = b"".join(wrapped)
    recovered = FILL.raw_packets(stream)[count:]
    assert len(recovered) == len(frames)
    for k, (raw, original) in enumerate(zip(recovered, frames, strict=True)):
        assert int.from_bytes(raw[:2], "big") ^ int.from_bytes(original[:2], "big") == (k ^ (k + count)) << 4
        assert raw[2:] == original[2:]
    return stream


def compare(pcm, expected):
    # 对短输出另报缺样数，只在两边共有的整数坐标比较。
    common = min(len(pcm), len(expected))
    diff = pcm[:common].astype(np.int32) - expected[:common]
    changed = np.flatnonzero(np.any(diff, axis=1))
    return dict(samples=len(pcm), missing_samples=len(expected) - len(pcm), different_values=int(np.count_nonzero(diff)),
                max_abs=int(np.abs(diff).max(initial=0)),
                first_last_changed=[int(changed[0]), int(changed[-1])] if len(changed) else [])


def run(encoder, drp, tmp):
    rows = {}
    for name, channels, cap in streams():
        folder = tmp / name
        folder.mkdir()
        n = len(channels[0])
        meta = [["position -1 1 0"], ["position 1 1 0"]][:len(channels)]
        path, frames = encode(encoder, folder, "programme", channels, meta, cap)
        silence_wav = [np.zeros(HOP, dtype="<i2") for _ in channels]
        _, silent = encode(encoder, folder, "silence", silence_wav, meta, cap)
        Bits(silent[0][:3]).expect((2, 2), (10, 0), (1, 0), (1, 1), (4, 13), (1, 1))
        mp4 = path.with_suffix(".mp4")
        reference = render(drp, mp4, "default")
        assert reference.shape == (n, 6) and not reference[:, len(channels):].any()
        assert np.all(np.max(np.abs(reference.astype(np.int32)), axis=0)[:len(channels)] > 0)
        pos = int(name.split("-")[1]) if name.startswith("pulse-") else None
        if pos is not None:
            assert np.flatnonzero(reference[:, 0] == reference[:, 0].max()).tolist() == [pos]
            assert reference[pos, 0] == 19661
        direct = render(drp, mp4, "objects")
        assert len(direct) == n // 32 * 32
        row = dict(ac41_sha256=sha(path.with_suffix(".ac4").read_bytes()), mp4_sha256=sha(mp4.read_bytes()),
                   silent_raw_frame_sha256=sha(silent[0]),
                   default_mp4_pcm16le_sha256=sha(reference.astype("<i2").tobytes()),
                   samples=n, objects=len(channels), ceiling=cap, objects_mp4=compare(direct, reference),
                   sync={})
        if pos is not None:
            row["objects_mp4"]["left_at_pulse"] = int(direct[pos, 0]) if pos < len(direct) else None
        for count in (0, 1, 2):
            media = folder / "padded.ac4"
            media.write_bytes(prefixed(silent[0], frames, count))
            offset = DELAY + count * HOP
            for mode in ("default", "objects"):
                pcm = render(drp, media, mode)
                assert len(pcm) >= offset + n
                comparison = compare(pcm[offset:offset + n], reference)
                if pos is not None:
                    comparison["left_at_pulse"] = int(pcm[offset + pos, 0])
                row["sync"][f"{count}-{mode}"] = comparison
                assert (comparison["different_values"] == 0) == (count > 0 or mode == "default")
        rows[name] = row
    return rows


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("encoder", type=Path)
    p.add_argument("out", type=Path)
    p.add_argument("--drp", default="drp")
    args = p.parse_args()
    with TemporaryDirectory(dir=args.out.parent) as work:
        save(args.out, run(args.encoder.resolve(), args.drp, Path(work).resolve()))
