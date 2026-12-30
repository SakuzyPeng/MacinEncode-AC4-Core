#!/usr/bin/env python3
"""用 DRP 两种模式逐采样核对短于 I 帧候选间隔的跨帧参数节目起播。"""

import argparse
import hashlib
import json
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory

import numpy as np
import soundfile as sf

from check_object_short_timing import executable
from check_ajoc_levels import render


def check(encoder, drp, work, samples):
    work.mkdir()
    tone = np.rint(12_000 * np.sin(2 * np.pi * 750 * np.arange(samples) / 48_000))
    sf.write(work / "tone.wav", tone.astype(np.int16), 48_000, subtype="PCM_16")
    scene = work / "tone.txt"
    scene.write_text("object tone.wav\nposition 0 1 0\ngain 0\n", encoding="utf-8")
    reference = {}
    result = {}
    for name, args in [
        ("default", []),
        ("n24", ["--iframe-interval", "24"]),
        ("linked", ["--iframe-interval", "24", "--time-diff", "--oamd-reuse"]),
    ]:
        out = work / name
        out.mkdir()
        subprocess.run([encoder, "ajoc", "--dynamic-core", *args, scene, out], check=True, capture_output=True)
        for extension in ("ac4", "mp4"):
            for mode in ("core", "objects"):
                key = f"{extension}_{mode}"
                pcm = render(drp, out / f"tone.{extension}", core=mode == "core")
                start = 3392 if extension == "ac4" else 0
                program = pcm[start : start + samples]
                if len(program) != samples or not np.any(program):
                    raise ValueError(f"{name} {key} 节目被截断或静音")
                if name == "default":
                    reference[key] = pcm
                    result[key] = hashlib.sha256(pcm.astype("<i2", copy=False).tobytes()).hexdigest()
                elif not np.array_equal(pcm, reference[key]):
                    raise ValueError(f"{name} {key} 与逐帧入口的 PCM 不同")
    return result


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("encoder", type=executable)
    parser.add_argument("--drp", type=executable, default="drp")
    args = parser.parse_args()
    with TemporaryDirectory() as scratch:
        print(json.dumps({
            samples: check(args.encoder, args.drp, Path(scratch) / str(samples), samples)
            for samples in (16_384, 98_304)
        }, indent=2))
