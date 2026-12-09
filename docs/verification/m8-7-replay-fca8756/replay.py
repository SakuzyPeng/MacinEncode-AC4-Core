"""ADR-0019 第 5 条的探针复现：用正式例程按登记的输入和选项编码，与 ADR-0011 两次试验登记的码流逐字节比较。

prepare 从 m6-rate-probe-1cd980e 的 prepare 产物重建三份记录所用的输入，只需 NumPy。encode 运行给定的 m3_encode，
对每组输入写统一偏移和余量细化两条流：统一偏移与登记的基线比较，余量细化与 44a1569 余量细化探针的结果比较，
共享声道的 16 组另比较 MP4。摘要中的输出目录记作 OUT。
"""

import argparse
from concurrent.futures import ThreadPoolExecutor
import hashlib
import json
from pathlib import Path
import shutil
import struct
import subprocess

import numpy as np

HERE = Path(__file__).resolve().parent
VERIFY = HERE.parent
FOLLOWUP = VERIFY / "m6-cbr-followup-44a1569"
SHARED = VERIFY / "m6-shared-allocation-52e031c"
M7 = VERIFY / "m7-1-b07e7f2"
M5 = VERIFY / "m5-acceptance-66e08f5"
RATE = 48_000
FRAME = 2048
MODES = {"simple": "--dynamic-core", "aspx": "--aspx"}


def sha(data):
    return hashlib.sha256(data).hexdigest()


def wave_file(path, data, format_tag):
    """M5 replay.py 的写法：单声道小端 PCM16 或 IEEE float32，float32 另写 fact 块。"""
    width = data.itemsize
    fmt = struct.pack("<HHIIHH", format_tag, 1, RATE, RATE * width, width, width * 8)
    chunks = [(b"fmt ", fmt)]
    if format_tag == 3:
        chunks = [(b"fmt ", fmt + b"\0\0"), (b"fact", struct.pack("<I", len(data)))]
    chunks.append((b"data", data.tobytes()))
    body = b"WAVE" + b"".join(tag + struct.pack("<I", len(value)) + value for tag, value in chunks)
    path.write_bytes(b"RIFF" + struct.pack("<I", len(body)) + body)


def read_wave(path):
    """读单声道 48 kHz 的 PCM16 或 float32，按 SoundFile 的 float32 读法返回：PCM16 除以 32768。"""
    data = path.read_bytes()
    assert data[:4] == b"RIFF" and data[8:12] == b"WAVE", path
    position, fmt, samples = 12, None, None
    while position < len(data):
        tag, size = data[position:position + 4], struct.unpack("<I", data[position + 4:position + 8])[0]
        value = data[position + 8:position + 8 + size]
        if tag == b"fmt ":
            fmt = struct.unpack("<HHIIHH", value[:16])
        elif tag == b"data":
            samples = value
        position += 8 + size + (size & 1)
    tag, channels, rate, _, _, bits = fmt
    assert channels == 1 and rate == RATE, path
    if (tag, bits) == (1, 16):
        return (np.frombuffer(samples, "<i2").astype(np.float32) / np.float32(32768)).astype(np.float32)
    assert (tag, bits) == (3, 32), path
    return np.frombuffer(samples, "<f4").copy()


def check(path, expected):
    actual = sha(path.read_bytes())
    assert actual == expected, f"{path}: {actual} != {expected}"


def prepare(probe, out):
    """probe 是 m6-rate-probe-1cd980e 的 prepare 输出目录，含 noise15.txt、noise5.txt 与 pink-0..14.wav。"""
    out.mkdir(parents=True)
    registered = json.loads((M7 / "input-hashes.json").read_text())
    # M7-1 cases.py 的 noise15、noise5：场景与 WAV 原样取自探针输入。
    for scene in ("noise15", "noise5"):
        directory = out / scene
        directory.mkdir()
        text = (probe / f"{scene}.txt").read_text()
        (directory / "scene.txt").write_text(text)
        for name in {line.split()[1] for line in text.splitlines() if line.startswith("object ")}:
            shutil.copyfile(probe / name, directory / name)
        for path in directory.iterdir():
            check(path, registered[f"{scene}/{path.name}"])
    # M7-1 cases.py 的共享环绕双对象：PCM16 最近偶数舍入，SoundFile 写出的 44 字节头。
    directory = out / "shared"
    directory.mkdir()
    phase = 2 * np.pi * 7312.5 * (np.arange(48000) / 48000)
    for name, peak, shift in (("weak.wav", 80, np.pi / 2), ("strong.wav", 16000, 0)):
        wave_file(directory / name, np.rint(peak * np.sin(phase + shift)).astype("<i2"), 1)
    (directory / "scene.txt").write_text(
        "object weak.wav\nposition -6/31 0 0\ngain 0\nobject strong.wav\nposition 0 0 0\ngain 0\n"
    )
    for path in directory.iterdir():
        check(path, registered[f"shared/{path.name}"])
    # M5 replay.py 的五锚点正弦。
    m5 = json.loads((M5 / "streams.json").read_text())["input_files_sha256"]
    directory = out / "anchors"
    directory.mkdir()
    time = np.arange(RATE) / RATE
    lines = []
    for i, (x, y, hz) in enumerate([(-1, 1, 750), (1, 1, 2250), (0, 1, 4500), (-1, 0, 7500), (1, 0, 12000)]):
        wave_file(directory / f"anchor-{i}.wav", np.asarray(np.rint(4096 * np.sin(2 * np.pi * hz * time)), "<i2"), 1)
        lines.append(f"object anchor-{i}.wav\nposition {x} {y} 0\ngain 0\n")
    (directory / "anchors.txt").write_text("".join(lines))
    for path in directory.iterdir():
        check(path, m5[path.name])
    # 44a1569 measure.py 的 inputs()：两端补静音的正弦，以及三种电平排列的五路粉噪。
    tones = np.column_stack([read_wave(directory / f"anchor-{i}.wav") for i in range(5)])
    pink = np.column_stack([read_wave(probe / f"pink-{i}.wav") for i in range(5)])[:16 * FRAME]
    divisors = [1, 2, 4, 16, 64]
    generated = {
        "guarded": np.pad(tones, ((4096, 4096), (0, 0))),
        "equal": pink / np.asarray([1] * 5, dtype="float32"),
        "descending": pink / np.asarray(divisors, dtype="float32"),
        "ascending": pink / np.asarray(divisors[::-1], dtype="float32"),
    }
    for name, samples in generated.items():
        target = out / name
        target.mkdir()
        for i, values in enumerate(samples.T):
            wave_file(target / f"anchor-{i}.wav", values.astype("<f4"), 3)
        shutil.copyfile(directory / "anchors.txt", target / "anchors.txt")


def cases():
    """（键，场景文件，核心，码率，策略，登记的 AC41 哈希，登记的 MP4 哈希或 None）。策略为 uniform 或 fill。"""
    result = []
    for row in json.loads((FOLLOWUP / "allocation.json").read_text()):
        for policy in ("uniform", "fill"):
            result.append((f"{row['scene']}-{row['mode']}-{row['kbps']}", f"{row['scene']}/anchors.txt",
                           row["mode"], row["kbps"], policy, row["policies"][policy]["ac41_sha256"], None))
    for scene in json.loads((FOLLOWUP / "onsets.json").read_text()):
        for track in scene["tracks"]:
            if track["kbps"] in (128, 256):
                result.append((f"{scene['scene']}-{scene['mode']}-{track['kbps']}",
                               f"{scene['scene']}/anchors.txt", scene["mode"], track["kbps"], track["policy"],
                               track["ac41_sha256"], None))
    for key, row in json.loads((SHARED / "shared.json").read_text()).items():
        scene, mode, kbps, _ = key.split("-")
        for policy, track in (("uniform", "uniform"), ("fill", "refined")):
            hashes = row["tracks"][track]
            result.append((key, f"{scene}/scene.txt", mode, int(kbps), policy, hashes["ac41_sha256"],
                           hashes["mp4_sha256"]))
    return result


def encode(encoder, inputs, work, jobs):
    work.mkdir(parents=True)

    def run(case):
        key, scene, mode, kbps, policy, ac41, mp4 = case
        out = work / f"{key}-{policy}"
        out.mkdir()
        flags = [MODES[mode], "--cbr", str(kbps)] + (["--refine-with-fill"] if policy == "fill" else [])
        result = subprocess.run([encoder, *flags, inputs / scene, out, "160"], capture_output=True, text=True)
        if result.returncode:
            raise RuntimeError(f"{key} {policy}: {result.stderr}")
        stem = Path(scene).stem
        actual = (sha((out / f"{stem}.ac4").read_bytes()), sha((out / f"{stem}.mp4").read_bytes()))
        return dict(key=key, policy=policy, ac41_match=actual[0] == ac41,
                    mp4_match=None if mp4 is None else actual[1] == mp4,
                    summary=result.stdout.strip().replace(str(out), "OUT"))

    with ThreadPoolExecutor(jobs) as pool:
        rows = list(pool.map(run, cases()))
    return rows


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    generate = commands.add_parser("prepare")
    generate.add_argument("probe", type=Path, help="m6-rate-probe-1cd980e prepare 的输出目录")
    generate.add_argument("inputs", type=Path)
    code = commands.add_parser("encode")
    code.add_argument("encoder", type=Path)
    code.add_argument("inputs", type=Path)
    code.add_argument("work", type=Path, help="新的实验目录")
    code.add_argument("--jobs", type=int, default=4)
    args = parser.parse_args()
    if args.command == "prepare":
        prepare(args.probe.resolve(), args.inputs.resolve())
    else:
        rows = encode(args.encoder.resolve(), args.inputs.resolve(), args.work.resolve(), args.jobs)
        print(json.dumps(rows, ensure_ascii=False, indent=1))
        mismatches = [row for row in rows if not row["ac41_match"] or row["mp4_match"] is False]
        assert not mismatches, mismatches
