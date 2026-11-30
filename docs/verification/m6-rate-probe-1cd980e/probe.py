"""ADR-0011 的码率探针。prepare 与 encode 只用 Python 标准库，measure 另用 Git、tar 和 Rust。

    python3 probe.py prepare SIGNALS_DIR INPUTS   # SIGNALS_DIR 为 m1_signals 的输出目录
    python3 probe.py encode M3_ENCODE INPUTS OUT  # 打印 JSON 汇总
    python3 probe.py measure INPUTS CONTROLS      # 复算拆分与 CBR 对照，复用本地码表和 Cargo 构建目录
"""

import argparse
import array
import hashlib
import json
import math
import os
import struct
import subprocess
import sys
from pathlib import Path
from tempfile import TemporaryDirectory

RATE = 48_000
FRAME = 2048
PINK = "pink_noise_rms_m20db.wav"
PINK_SAMPLES = 196_608
# 对象 k 的第 n 个采样取粉噪的 (n + k × SHIFT) mod PINK_SAMPLES，即循环左移。
SHIFT = 13_107
# 前五个是五锚点的位置；其余落在标准精度网格上（x、y 以 1/31 为步长）。
POSITIONS = [
    ("-1", "1"), ("1", "1"), ("0", "1"), ("-1", "0"), ("1", "0"),
    ("-1", "-1"), ("1", "-1"), ("-15/31", "1"), ("15/31", "1"), ("-1", "15/31"),
    ("1", "15/31"), ("0", "-1"), ("-15/31", "0"), ("15/31", "0"), ("0", "0"),
]
SCENES = {"noise5": 5, "noise15": 15}
MODES = {"simple": "--dynamic-core", "aspx": "--aspx"}
CAPS = (160, 136)
ENCODER_COMMIT = "1cd980e0b483a922462f58cf4e5dfdfd71e4aaed"


def read_float32(path):
    """m1_signals 写出的单声道 IEEE float32 WAV。"""
    data = path.read_bytes()
    offset = 12
    fmt = samples = None
    while offset < len(data):
        tag, size = data[offset:offset + 4], struct.unpack_from("<I", data, offset + 4)[0]
        body = data[offset + 8:offset + 8 + size]
        if tag == b"fmt ":
            fmt = struct.unpack_from("<HHIIHH", body)
        elif tag == b"data":
            samples = array.array("f")
            samples.frombytes(body)
        offset += 8 + size + (size & 1)
    if fmt is None or fmt[:3] != (3, 1, RATE) or fmt[5] != 32 or samples is None:
        raise ValueError(f"{path} 不是 48 kHz 单声道 float32 WAV")
    if sys.byteorder != "little":
        samples.byteswap()
    return samples


def write_float32(path, samples):
    data = array.array("f", samples)
    if sys.byteorder != "little":
        data.byteswap()
    payload = data.tobytes()
    fmt = struct.pack("<HHIIHH", 3, 1, RATE, RATE * 4, 4, 32) + b"\0\0"
    chunks = [(b"fmt ", fmt), (b"fact", struct.pack("<I", len(samples))), (b"data", payload)]
    body = b"WAVE" + b"".join(tag + struct.pack("<I", len(value)) + value for tag, value in chunks)
    path.write_bytes(b"RIFF" + struct.pack("<I", len(body)) + body)


def prepare(signals, inputs):
    inputs.mkdir(parents=True, exist_ok=False)
    pink = read_float32(signals / PINK)
    if len(pink) != PINK_SAMPLES:
        raise ValueError(f"{PINK} 应有 {PINK_SAMPLES} 个采样")
    for k in range(len(POSITIONS)):
        start = k * SHIFT
        write_float32(inputs / f"pink-{k}.wav", pink[start:] + pink[:start])
    for name, count in SCENES.items():
        lines = [
            f"object pink-{k}.wav\nposition {x} {y} 0\ngain 0\n"
            for k, (x, y) in enumerate(POSITIONS[:count])
        ]
        (inputs / f"{name}.txt").write_text("".join(lines), encoding="utf-8")
    lfe = [0.1 * math.sin(2 * math.pi * 60 * n / RATE) for n in range(PINK_SAMPLES)]
    write_float32(inputs / "lfe-60.wav", lfe)
    noise5 = (inputs / "noise5.txt").read_text(encoding="utf-8")
    (inputs / "noise5-lfe.txt").write_text(noise5 + "lfe lfe-60.wav\n", encoding="utf-8")


def raw_frame_sizes(sync):
    """AC41 同步帧：同步字、16 位帧长（0xFFFF 时另跟 24 位）、raw 帧、CRC。"""
    if not sync:
        raise ValueError("同步流为空")
    sizes, i = [], 0
    while i < len(sync):
        if len(sync) - i < 4:
            raise ValueError(f"偏移 {i} 的 AC41 帧头不完整")
        if sync[i:i + 2] != b"\xac\x41":
            raise ValueError(f"偏移 {i} 不是 AC41 同步字")
        size, head = int.from_bytes(sync[i + 2:i + 4], "big"), 4
        if size == 0xFFFF:
            if len(sync) - i < 7:
                raise ValueError(f"偏移 {i} 的 24 位帧长不完整")
            size, head = int.from_bytes(sync[i + 4:i + 7], "big"), 7
        end = i + head + size + 2
        if size == 0 or end > len(sync):
            raise ValueError(f"偏移 {i} 的 raw 帧为空或载荷、CRC 不完整")
        sizes.append(size)
        i = end
    return sizes


def encode(encoder, inputs, out):
    out.mkdir(parents=True, exist_ok=False)
    rows = []
    for name in SCENES:
        for mode, flag in MODES.items():
            for cap in CAPS:
                target = out / f"{name}-{mode}-{cap}"
                target.mkdir()
                run = subprocess.run(
                    [str(encoder), flag, str(inputs / f"{name}.txt"), str(target), str(cap)],
                    capture_output=True, text=True,
                )
                row = dict(scene=name, mode=mode, ceiling=cap)
                if run.returncode != 0:
                    row["error"] = run.stderr.strip().splitlines()[-1]
                else:
                    sync = (target / f"{name}.ac4").read_bytes()
                    sizes = raw_frame_sizes(sync)
                    if len(sizes) != (PINK_SAMPLES + 3392 + FRAME - 1) // FRAME:
                        raise ValueError(f"{name} 的帧数与输入长度、编码延迟不符")
                    seconds = len(sizes) * FRAME / RATE
                    row.update(
                        frames=len(sizes),
                        max_raw_frame_bytes=max(sizes),
                        mean_raw_kbps=round(sum(sizes) * 8 / seconds / 1000, 1),
                        sync_sha256=hashlib.sha256(sync).hexdigest(),
                        mp4_sha256=hashlib.sha256((target / f"{name}.mp4").read_bytes()).hexdigest(),
                    )
                rows.append(row)
    print(json.dumps(rows, ensure_ascii=False, indent=1))


def measure(inputs, out):
    here = Path(__file__).resolve().parent
    repo = here.parents[2]
    metadata = subprocess.check_output(
        ["cargo", "metadata", "--locked", "--no-deps", "--format-version", "1"], cwd=repo,
    )
    target = Path(json.loads(metadata)["target_directory"])
    tables = Path(os.environ.get("MACINENCODE_SPEC_TABLES", target / "spec-tables")).resolve()
    if not all((tables / name).is_file() for name in ("asf_tables.rs", "aspx_tables.rs", "ajoc_tables.rs")):
        raise ValueError("请先按 README 生成全部码表")
    out.mkdir(parents=True, exist_ok=False)
    env = dict(os.environ, CARGO_TARGET_DIR=str(target), MACINENCODE_SPEC_TABLES=str(tables),
               M6_PROBE_SOURCE=str(here / "core_side_split.rs"), M6_INPUTS=str(inputs.resolve()),
               M6_OUTPUT=str(out.resolve()))
    with TemporaryDirectory(prefix="m6-rate-probe-") as scratch:
        archive = subprocess.check_output(
            ["git", "archive", ENCODER_COMMIT, "Cargo.toml", "Cargo.lock", "rust-toolchain.toml",
             "crates", "spec/MANIFEST.json"], cwd=repo,
        )
        subprocess.run(["tar", "-xf", "-"], input=archive, cwd=scratch, check=True)
        subprocess.run(["git", "apply", "--unidiff-zero", here / "measure.patch"], cwd=scratch,
                       env=dict(env, GIT_CEILING_DIRECTORIES=str(Path(scratch).parent)), check=True)
        subprocess.run(["cargo", "test", "--locked", "--release", "--all-features", "--lib",
                        "m6_probe_", "--", "--nocapture", "--test-threads=1"],
                       cwd=scratch, env=env, check=True)
    streams = json.loads((here / "results.json").read_text(encoding="utf-8"))["cbr_controls"]["streams"]
    for name, expected in streams.items():
        sync = (out / f"{name}.ac4").read_bytes()
        rate = expected["target_raw_bps"]
        budgets = [2 * (k + 1) * rate // 375 - 2 * k * rate // 375 for k in range(expected["frames"])]
        if raw_frame_sizes(sync) != budgets or hashlib.sha256(sync).hexdigest() != expected["sync_sha256"]:
            raise ValueError(f"{name} 的帧长或同步流 SHA-256 与登记值不符")


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = parser.add_subparsers(dest="command", required=True)
    p = sub.add_parser("prepare")
    p.add_argument("signals", type=Path)
    p.add_argument("inputs", type=Path)
    e = sub.add_parser("encode")
    e.add_argument("encoder", type=Path)
    e.add_argument("inputs", type=Path)
    e.add_argument("out", type=Path)
    m = sub.add_parser("measure")
    m.add_argument("inputs", type=Path)
    m.add_argument("out", type=Path)
    args = parser.parse_args()
    if args.command == "prepare":
        prepare(args.signals, args.inputs)
    elif args.command == "encode":
        encode(args.encoder, args.inputs, args.out)
    else:
        measure(args.inputs, args.out)


if __name__ == "__main__":
    main()
