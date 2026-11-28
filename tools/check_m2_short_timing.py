#!/usr/bin/env python3
"""用 Dolby Reference Player 复测 ADR-0004 的 2049 采样单对象脉冲。需要 NumPy 和 SoundFile。"""

import argparse
from pathlib import Path
import re
import shutil
import subprocess
import sys
from tempfile import TemporaryDirectory

import numpy as np
import soundfile as sf


SAMPLES = 2049
DELAY = 3392
DRP_OPTIONS = (
    "--print-info", "--out-ch-config", "5.1", "--volume", "1",
    "--ac4dec-out-ref-level", "-31", "--ac4dec-dap-enabled", "false",
    "--ac4dec-drc-enabled", "false", "--ac4dec-limiter-enabled", "false",
    "--disable-oar", "false", "--oar-limiter-enable", "false",
    "--ac4dec-drop-delay", "false", "--oar-drop-delay", "false",
)


def executable(name):
    path = shutil.which(name)
    if path is None:
        raise argparse.ArgumentTypeError(f"找不到可执行文件 {name}")
    return Path(path).resolve()


def run(args, directory):
    process = subprocess.run(
        args, cwd=directory, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT, text=True, timeout=60,
    )
    if process.returncode:
        raise RuntimeError(f"{Path(args[0]).name} 退出码 {process.returncode}")
    return process.stdout


def check(args, directory, position):
    source = directory / "pulse.wav"
    scene = directory / "pulse.txt"
    samples = np.zeros(SAMPLES, dtype=np.int16)
    samples[position] = 26213
    sf.write(source, samples, 48000, subtype="PCM_16")
    scene.write_text("object pulse.wav\nposition -1 1 0\n", encoding="utf-8")
    run([args.encoder, scene, directory, "160"], directory)
    passed = True
    for extension in ("ac4", "mp4"):
        media = scene.with_suffix("." + extension)
        decoded = directory / f"{extension}.wav"
        mode = ["--ac4dec-out-cplx-level", "objects"] if args.mode == "objects" else []
        log = run([args.drp, *DRP_OPTIONS, *mode, "--audio-out-file", decoded, media], directory)
        if (
            "EoS detected" not in log
            or not re.search(r"CRC errors\s*:\s*No\b", log)
            or re.search(r"\[ERROR\]|failed to parse|parsing error", log, re.I)
        ):
            raise RuntimeError(f"{media.name} 解码未正常结束或有解析错误")
        info = sf.info(decoded)
        if (info.samplerate, info.channels, info.subtype) != (48000, 6, "PCM_16"):
            raise ValueError(f"{decoded.name} 输出格式与 48 kHz 六声道 PCM16 不符")
        pcm, _ = sf.read(decoded, dtype="int16", always_2d=True)
        left = pcm[:, 0].astype(np.int32)
        magnitude = np.abs(left)
        peak = int(magnitude.max(initial=0))
        indices = np.flatnonzero(magnitude == peak) if peak else []
        offset = DELAY if extension == "ac4" else 0
        expected = offset + position
        length_ok = len(left) >= DELAY + SAMPLES if extension == "ac4" else len(left) == SAMPLES
        value = int(left[expected]) if expected < len(left) else None
        ok = length_ok and len(indices) == 1 and int(indices[0]) == expected and value == peak
        observed = str(int(indices[0])) if len(indices) == 1 else f"{len(indices)} 个峰位"
        print(position, extension, len(left), expected, observed, value if value is not None else "—",
              "PASS" if ok else "FAIL", sep="\t")
        passed &= ok
    return passed


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--encoder", required=True, type=executable, help="开启 spec-tables 的 m2_encode")
    parser.add_argument("--drp", default="drp", type=executable, help="Dolby Reference Player 命令行程序")
    parser.add_argument("--mode", choices=("default", "objects"), default="default")
    args = parser.parse_args()
    print("输入位置\t封装\t每声道采样数\t预期峰位\t实测峰位\t预期位置的 PCM16\t结果")
    passed = True
    for position in (0, 2047, 2048):
        with TemporaryDirectory() as temporary:
            passed &= check(args, Path(temporary), position)
    return 0 if passed else 1


if __name__ == "__main__":
    try:
        sys.exit(main())
    except (OSError, RuntimeError, ValueError, subprocess.TimeoutExpired) as error:
        sys.exit(f"check_m2_short_timing: {error}")
