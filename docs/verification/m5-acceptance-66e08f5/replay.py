"""ADR-0010 双平台验收。prepare 使用 NumPy、SoundFile 及 m1_signals 生成的 WAV；encode 仅需 Python 标准库。"""

import argparse
import hashlib
import json
import struct
import subprocess
from pathlib import Path


RATE = 48_000
CAPS = (136, 160)
MODES = {"simple": "--dynamic-core", "aspx": "--aspx"}
VERIFICATION = Path(__file__).resolve().parents[1]


def wave_file(path, data, format_tag):
    """单声道小端 PCM16 或 IEEE float32，RIFF 中不写时间戳。"""
    width = data.itemsize
    fmt = struct.pack("<HHIIHH", format_tag, 1, RATE, RATE * width, width, width * 8)
    chunks = [(b"fmt ", fmt)]
    if format_tag == 3:
        chunks = [(b"fmt ", fmt + b"\0\0"), (b"fact", struct.pack("<I", len(data)))]
    chunks.append((b"data", data.tobytes()))
    body = b"WAVE" + b"".join(tag + struct.pack("<I", len(value)) + value for tag, value in chunks)
    path.write_bytes(b"RIFF" + struct.pack("<I", len(body)) + body)


def prepare(signals, directory):
    import numpy as np
    import soundfile as sf

    directory.mkdir(parents=True, exist_ok=False)
    quality = json.loads((VERIFICATION / "m5-quality-trim-ccc6717/audio.json").read_text())["details"]
    expected_pcm = {row["case"]: row["input_f32le_sha256"] for row in quality}
    cases = []

    def write(name, values, pcm16=False):
        data = np.asarray(values, dtype="<i2" if pcm16 else "<f4")
        if name in expected_pcm and hashlib.sha256(data.tobytes()).hexdigest() != expected_pcm[name]:
            raise ValueError(f"{name} 的 PCM 与音质验收记录不符")
        wave_file(directory / (name + ".wav"), data, 1 if pcm16 else 3)

    def scene(name, fullband, low, ceilings, samples, reject=False):
        lines = list(fullband)
        if low:
            lines.append(f"lfe {low}.wav\n")
        (directory / (name + ".txt")).write_text("".join(lines), encoding="utf-8")
        for cap in ceilings:
            for mode in MODES:
                cases.append(dict(scene=name, mode=mode, ceiling=cap, samples=samples,
                                  fullband_objects=len(fullband), lfe=bool(low), reject=reject))

    def obj(file, x, y):
        return f"object {file}.wav\nposition {x} {y} 0\ngain 0\n"

    time = np.arange(RATE) / RATE
    anchors = []
    for i, (x, y, hz) in enumerate([(-1, 1, 750), (1, 1, 2250), (0, 1, 4500),
                                     (-1, 0, 7500), (1, 0, 12000)]):
        name = f"anchor-{i}"
        write(name, np.rint(4096 * np.sin(2 * np.pi * hz * time)), True)
        anchors.append(obj(name, x, y))
    phase = 2 * np.pi * 16687.5 * time
    write("weak", np.rint(80 * np.sin(phase + np.pi / 4)), True)
    write("loud", np.rint(16000 * np.sin(phase)), True)
    pair = [obj("weak", 8 / 31 - 1, 1), obj("loud", 1, 1)]
    event15 = anchors * 3
    event15[0] += "event 2081 0 position 1 1 0\nevent 8193 0 position -1 1 0\n"
    write("tone", 10**(-10 / 20) * np.sin(2 * np.pi * 60 * time))
    write("silence-48000", np.zeros(RATE))
    for name, objects in [("anchors", anchors), ("panned-45-pair", pair), ("event15", event15)]:
        scene(name, objects, None, [160], RATE)
        scene(name + "-lfe", objects, "tone", [160], RATE)
    scene("anchors-muted", anchors, "silence-48000", [160], RATE)

    def standard(name):
        data, rate = sf.read(signals / name, dtype="float64")
        if data.ndim != 1 or rate != RATE:
            raise ValueError(f"{name} 的采样率或声道数不符")
        return data

    def tapered(data):
        fade = np.sin(np.linspace(0, np.pi / 2, 2048)) ** 2
        data[:2048] *= fade
        data[-2048:] *= fade[::-1]
        return data

    n = np.arange(98304)
    pink = standard("pink_noise_rms_m20db.wav")
    freqs = np.fft.rfftfreq(len(pink), 1 / RATE)
    spectrum = np.fft.rfft(pink)
    spectrum[(freqs < 20) | (freqs > 250)] = 0
    pink = tapered(np.fft.irfft(spectrum, n=len(pink)))
    pink *= 0.1 / np.sqrt(np.mean(pink * pink))
    lows = {
        "60Hz": tapered(10**(-10 / 20) * np.sin(2 * np.pi * 60 * n / RATE)),
        "100Hz": standard("sine_100hz_m06dbfs.wav"),
        "200Hz": tapered(10**(-6 / 20) * np.sin(2 * np.pi * 200 * n / RATE)),
        "pink20-250": pink,
        "300Hz-even": 10**(-6 / 20) * np.cos(2 * np.pi * 300 * (np.arange(102400) + 0.5) / RATE),
        "300Hz-reject": tapered(10**(-6 / 20) * np.sin(2 * np.pi * 300 * n / RATE)),
        "997Hz-reject": standard("sine_997hz_m06dbfs.wav"),
        "gaussian": 0.5 * np.exp(-0.5 * ((np.arange(RATE) - 28800) / 127) ** 2),
    }
    for name, data in lows.items():
        write(name, data)
        silence = f"silence-{len(data)}"
        if not (directory / (silence + ".wav")).exists():
            write(silence, np.zeros(len(data)))
        scene(name, [obj(silence, 0, 1)], name, CAPS, len(data), name.endswith("-reject"))
    (directory / "cases.json").write_text(json.dumps(cases, indent=2) + "\n")


def check_inputs(directory):
    record = json.loads(Path(__file__).with_name("streams.json").read_text())
    digests = {p.name: hashlib.sha256(p.read_bytes()).hexdigest() for p in directory.iterdir() if p.is_file()}
    if digests != record["input_files_sha256"]:
        raise ValueError("场景、WAV 或用例清单与登记输入不符")
    return record


def encode(encoder, directory, output):
    check_inputs(directory)
    output.mkdir(parents=True, exist_ok=False)
    rejections = {}
    for case in json.loads((directory / "cases.json").read_text()):
        name, mode, ceiling = case["scene"], case["mode"], case["ceiling"]
        dest = output / f"{mode}-{ceiling}"
        dest.mkdir(exist_ok=True)
        result = subprocess.run([encoder, MODES[mode], directory / (name + ".txt"), dest, str(ceiling)],
                                capture_output=True, text=True, timeout=90)
        files = [dest / (name + ext) for ext in (".ac4", ".mp4")]
        if case["reject"]:
            if (result.returncode != 1 or not result.stderr.startswith("the LFE input of frame 0 has ")
                    or any(f.exists() for f in files)):
                raise ValueError(f"{name}/{mode}/{ceiling} 的预检异常：{result.stderr}")
            rejections[f"{name}/{mode}/{ceiling}"] = result.stderr.strip()
        elif result.returncode or not all(f.is_file() and f.stat().st_size for f in files):
            raise ValueError(f"{name}/{mode}/{ceiling} 编码失败：{result.stderr}")
    (output / "rejections.json").write_text(json.dumps(rejections, indent=2) + "\n")


def compare(inputs, first, second):
    record = check_inputs(inputs)
    if first.samefile(second):
        raise ValueError("两个平台的输出目录指向了同一处")
    expected = {Path("rejections.json")}
    for row in record["outputs"]:
        folder = Path(f"{row['mode']}-{row['ceiling']}")
        for suffix, field in [(".ac4", "ac41"), (".mp4", "mp4")]:
            path = folder / (row["scene"] + suffix)
            expected.add(path)
            data = (first / path).read_bytes()
            if data != (second / path).read_bytes():
                raise ValueError(f"{path} 两平台输出不同")
            if len(data) != row[field + "_bytes"] or hashlib.sha256(data).hexdigest() != row[field + "_sha256"]:
                raise ValueError(f"{path} 与登记输出不符")
    history = json.loads((VERIFICATION / "m5-quality-trim-ccc6717/audio.json").read_text())
    failures = {f"{r['case']}/{r['codec']}/{r['scale_factor_ceiling']}": r["stderr"]
                for r in history["details"] if r["expected_rejection"]}
    for output in (first, second):
        if {p.relative_to(output) for p in output.rglob("*") if p.is_file()} != expected:
            raise ValueError(f"{output} 的输出文件清单不符")
        if json.loads((output / "rejections.json").read_text()) != failures:
            raise ValueError(f"{output} 的负例诊断不符")
    print(f"{len(record['outputs'])} 对同步流和同数 MP4 逐字节一致，{len(failures)} 组负例诊断一致。")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    generate = commands.add_parser("prepare")
    generate.add_argument("signals", type=Path)
    generate.add_argument("inputs", type=Path)
    run = commands.add_parser("encode")
    run.add_argument("encoder", type=Path)
    run.add_argument("inputs", type=Path)
    run.add_argument("output", type=Path)
    verify = commands.add_parser("compare")
    verify.add_argument("inputs", type=Path)
    verify.add_argument("first", type=Path)
    verify.add_argument("second", type=Path)
    args = parser.parse_args()
    if args.command == "prepare":
        prepare(args.signals, args.inputs)
    elif args.command == "encode":
        encode(args.encoder.resolve(), args.inputs.resolve(), args.output.resolve())
    else:
        compare(args.inputs, args.first, args.second)
