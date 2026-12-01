"""重建 11 个标准输入，核对两种量化方式的码流及两个解码器的节目 PCM。"""

import argparse
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory

import numpy as np
import soundfile as sf

from common import LIB_DELAY, drp_pcm, encode, lib_pcm, save, sha
from transients import pcm16


def probe(examples, libre, tmp):
    subprocess.run([examples / "m1_signals", tmp], capture_output=True, check=True)
    inputs = sorted(tmp.glob("*.wav"))
    assert len(inputs) == 11
    rows = []
    for wav in inputs:
        length = sf.info(wav).frames
        for cap in (136, 160):
            with TemporaryDirectory(dir=tmp) as work:
                folder = Path(work)
                sync = encode(examples, folder / "adaptive", wav, "adaptive", cap)
                refined = encode(examples, folder / "refine", wav, "refine", cap)
                for suffix in (".mp4", ".ac4"):
                    assert sync.with_suffix(suffix).read_bytes() == refined.with_suffix(suffix).read_bytes()
                lib = lib_pcm(libre, sync)[LIB_DELAY:LIB_DELAY + length]
                drp = drp_pcm(sync.with_suffix(".mp4"))
                assert len(lib) == len(drp) == length
                if wav.stem == "silence":
                    assert not lib.any() and not drp.any()
                # DRP 哈希沿用 2026-11-26 的六声道交织口径。drp_pcm 已检查其余五路全零。
                surround = np.zeros((length, 6), dtype="<i2")
                surround[:, 2] = drp
                rows.append(dict(signal=wav.stem, cap=cap, input_sha256=sha(wav.read_bytes()),
                                 ac41_sha256=sha(sync.read_bytes()), mp4_sha256=sha(sync.with_suffix(".mp4").read_bytes()),
                                 lib_mono_i16le_sha256=sha(pcm16(lib).tobytes()),
                                 drp_51_i16le_sha256=sha(surround.tobytes())))
    return rows


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    for name in ("examples", "librempeg", "out_json"):
        p.add_argument(name, type=Path)
    args = p.parse_args()
    with TemporaryDirectory(dir=args.out_json.parent) as work:
        save(args.out_json, probe(args.examples.resolve(), args.librempeg.resolve(), Path(work).resolve()))
