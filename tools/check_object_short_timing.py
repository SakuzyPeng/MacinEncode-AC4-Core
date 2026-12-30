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
HOP = 2048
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


def encode(encoder, directory, samples):
    source = directory / "pulse.wav"
    scene = directory / "pulse.txt"
    sf.write(source, samples, 48000, subtype="PCM_16")
    scene.write_text("object pulse.wav\nposition -1 1 0\n", encoding="utf-8")
    run([encoder, scene, directory, "160"], directory)
    return scene


def decode(drp, media, decoded, mode):
    options = ["--ac4dec-out-cplx-level", "objects"] if mode == "objects" else []
    log = run([drp, *DRP_OPTIONS, *options, "--audio-out-file", decoded, media], decoded.parent)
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
    return pcm


def left_peak(pcm):
    magnitude = np.abs(pcm[:, 0].astype(np.int32))
    peak = int(magnitude.max(initial=0))
    return peak, np.flatnonzero(magnitude == peak) if peak else []


def check_preroll(args, directory, samples, position, reference):
    # 对照保留两个跳步预卷和一个跳步尾部静音，播放器完成渲染后再截取原节目。
    warm = directory / "preroll"
    warm.mkdir()
    lead = 2 * HOP
    scene = encode(args.encoder, warm, np.pad(samples, (lead, HOP)))
    pcm = decode(args.drp, scene.with_suffix(".ac4"), warm / "render.wav", args.mode)
    window = pcm[DELAY + lead:DELAY + lead + SAMPLES]
    peak, indices = left_peak(reference)
    if len(reference) != SAMPLES or len(window) != SAMPLES:
        print(f"预卷对照 {position}，参考 {len(reference)} 个采样，截取 {len(window)} 个采样，FAIL")
        return False
    if len(indices) != 1 or indices[0] != position or reference[position, 0] != peak:
        print(f"预卷对照 {position}，默认模式参考脉冲未出现在预期位置，FAIL")
        return False
    differences = int(np.count_nonzero(window != reference))
    print(f"预卷对照 {position}，六声道相差 {differences} 个 PCM16 值，{'PASS' if differences == 0 else 'FAIL'}")
    return differences == 0


def check(args, directory, position):
    samples = np.zeros(SAMPLES, dtype=np.int16)
    samples[position] = 26213
    scene = encode(args.encoder, directory, samples)
    passed = True
    for extension in ("ac4", "mp4"):
        media = scene.with_suffix("." + extension)
        pcm = decode(args.drp, media, directory / f"{extension}.wav", args.mode)
        left = pcm[:, 0]
        peak, indices = left_peak(pcm)
        offset = DELAY if extension == "ac4" else 0
        expected = offset + position
        length_ok = len(left) >= DELAY + SAMPLES if extension == "ac4" else len(left) == SAMPLES
        value = int(left[expected]) if expected < len(left) else None
        ok = length_ok and len(indices) == 1 and int(indices[0]) == expected and value == peak
        observed = str(int(indices[0])) if len(indices) == 1 else f"{len(indices)} 个峰位"
        print(position, extension, len(left), expected, observed, value if value is not None else "—",
              "PASS" if ok else "FAIL", sep="\t")
        passed &= ok
        if extension == "mp4" and args.preroll_control:
            reference = pcm if args.mode == "default" else decode(
                args.drp, media, directory / "default-reference.wav", "default"
            )
            passed &= check_preroll(args, directory, samples, position, reference)
    return passed


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--encoder", required=True, type=executable, help="开启 spec-tables 的 object_encode")
    parser.add_argument("--drp", default="drp", type=executable, help="Dolby Reference Player 命令行程序")
    parser.add_argument("--mode", choices=("default", "objects"), default="default")
    parser.add_argument("--preroll-control", action="store_true",
                        help="额外比较渲染后裁剪的同步帧与默认模式的原始 MP4")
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
        sys.exit(f"check_object_short_timing: {error}")
