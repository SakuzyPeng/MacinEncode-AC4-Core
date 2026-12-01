"""ADR-0012 M7-1 的输入与编码矩阵。两平台共用同一份输入。"""

import argparse
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass
from pathlib import Path
import errno
import shutil
import os
import subprocess
import sys
import tempfile

import numpy as np
import soundfile as sf

HERE = Path(__file__).resolve().parent
VERIFY = HERE.parent
ROOT = VERIFY.parents[1]
sys.path.insert(0, str(VERIFY / "m6-acceptance-863bd0f"))
from replay import MODES, load_module, save, sha

BANDS = (23, 15, 12, 9, 7, 5, 3, 1)
SCENES = {
    "noise15": 15,
    "shared": 2,
    "panned": 2,
    "panned-solo": 1,
    "event15": 15,
    "event5": 5,
    "anchors": 5,
    "short-noise": 5,
    "noise5": 5,
    "transition": 2,
}


@dataclass(frozen=True)
class Case:
    scene: str
    mode: str
    lfe: bool
    rate: int
    bands: int
    sparse: bool = False
    absent: bool = False

    @property
    def key(self):
        suffix = ("-s" if self.sparse else "") + ("-a" if self.absent else "")
        return f"{self.scene}-{self.mode}{'-lfe' if self.lfe else ''}-{self.rate}-b{self.bands}{suffix}"

    @property
    def samples(self):
        if self.scene in ("noise15", "noise5"):
            return 196608
        return 40960 if self.scene == "transition" else 48000

    @property
    def objects(self):
        return SCENES[self.scene]


def cases():
    result = []
    for mode in MODES:
        for lfe in (False, True):
            for bands in (23, 12, 7):
                for scene in ("anchors", "short-noise", "panned", "panned-solo"):
                    result.append(Case(scene, mode, lfe, 0, bands))
                if mode == "aspx":
                    result.append(Case("noise5", mode, lfe, 0, bands))
                for rate in (128, 256, 768):
                    for scene in ("noise15", "shared", "panned", "event5" if rate == 128 else "event15"):
                        result.append(Case(scene, mode, lfe, rate, bands))
            control_bands = BANDS if (mode, lfe) == ("simple", False) else (7,)
            for bands in control_bands:
                for sparse, absent in ((False, False), (True, False), (False, True), (True, True)):
                    result.append(Case("transition", mode, lfe, 0, bands, sparse, absent))
            if not lfe and mode == "simple":
                # 历史探针的完整 24 组还包括五对象和 1500 kbps。
                for scene in ("noise5", "noise15"):
                    for rate in (128, 256, 768, 1500):
                        for bands in (23, 12, 7):
                            candidate = Case(scene, mode, lfe, rate, bands)
                            if candidate not in result:
                                result.append(candidate)
    for mode in MODES:
        for lfe in (False, True):
            for name, rate in (("transition", 128), ("noise15", 128), ("event15", 256)):
                result.append(Case(name, mode, lfe, rate, 7, True, True))
    return result


def link_input(source, destination):
    try:
        os.link(source, destination)
    except OSError as error:
        if error.errno != errno.EXDEV:
            raise
        shutil.copyfile(source, destination)


def prepare(m6, out):
    out.mkdir(parents=True)
    m5 = load_module("m5", VERIFY / "m5-acceptance-66e08f5/replay.py")
    m5.check_inputs(m6 / "scenes")
    noise = load_module("bands_probe", VERIFY / "m7-parameter-bands-d77e186/probe.py")
    noise.check_inputs(m6 / "noise")
    pink = sf.read(m6 / "noise/pink-0.wav", dtype="float32")[0]
    for i in range(15):
        values, rate = sf.read(m6 / f"noise/pink-{i}.wav", dtype="float32")
        assert rate == 48000 and np.array_equal(values, np.roll(pink, -i * 13107))
    for name in SCENES:
        directory = out / name
        directory.mkdir()
        if name in ("noise15", "noise5", "short-noise"):
            source = m6 / "noise" / (("noise5" if name == "short-noise" else name) + ".txt")
        elif name in ("anchors", "event15", "event5", "panned", "panned-solo"):
            original = {"event5": "event15", "panned": "panned-45-pair", "panned-solo": "panned-45-pair"}.get(
                name, name
            )
            source = m6 / "scenes" / (original + ".txt")
        else:
            source = None
        if source:
            scene = source.read_text()
            if name == "event5":
                scene = "object ".join(scene.split("object ")[:6])
            if name == "panned-solo":
                scene = "object ".join(scene.split("object ")[:2])
            for wav in {line.split()[1] for line in scene.splitlines() if line.startswith("object ")}:
                if name == "short-noise":
                    samples, rate = sf.read(source.parent / wav, frames=48000, dtype="float32")
                    sf.write(directory / wav, samples, rate, subtype="FLOAT")
                else:
                    link_input(source.parent / wav, directory / wav)
        elif name == "shared":
            # tools/check_m3_levels.py 的 shared-surround-pair，PCM16 最近偶数舍入。
            phase = 2 * np.pi * 7312.5 * (np.arange(48000) / 48000)
            for wav, peak, shift in (("weak.wav", 80, np.pi / 2), ("strong.wav", 16000, 0)):
                sf.write(directory / wav, np.rint(peak * np.sin(phase + shift)).astype("<i2"), 48000)
            scene = "object weak.wav\nposition -6/31 0 0\ngain 0\nobject strong.wav\nposition 0 0 0\ngain 0\n"
        else:
            n = np.arange(40960)
            frame = n // 2048
            for wav, hz, starts, stops in (
                ("left.wav", 523, (2, 13), (5, 16)),
                ("right.wav", 2761, (3, 14), (8, 18)),
            ):
                on = ((frame >= starts[0]) & (frame < stops[0])) | ((frame >= starts[1]) & (frame < stops[1]))
                sf.write(
                    directory / wav,
                    (0.125 * np.sin(n * (2 * np.pi * hz / 48000)) * on).astype("<f4"),
                    48000,
                    subtype="FLOAT",
                )
            scene = "object left.wav\nposition -1 1 0\nobject right.wav\nposition 1 1 0\n"
        (directory / "scene.txt").write_text(scene)
        if name == "transition":
            sf.write(
                directory / "low.wav",
                (0.1 * np.sin(np.arange(40960) * 2 * np.pi / 1024)).astype("<f4"),
                48000,
                subtype="FLOAT",
            )
        else:
            low = m6 / ("noise/lfe-60.wav" if name in ("noise15", "noise5") else "scenes/tone.wav")
            link_input(low, directory / "low.wav")
        (directory / "with-low.txt").write_text(scene + "lfe low.wav\n")
    return {str(p.relative_to(out)): sha(p.read_bytes()) for p in sorted(out.glob("*/*"))}


def encode_case(c, encoder, inputs, out):
    dest = out / c.key
    dest.mkdir()
    path = inputs / c.scene / ("with-low.txt" if c.lfe else "scene.txt")
    flags = [MODES[c.mode], "--bands", str(c.bands)]
    if c.rate:
        flags.extend(["--cbr", str(c.rate)])
    if c.sparse:
        flags.append("--sparse")
    if c.absent:
        flags.append("--absent")
    result = subprocess.run([encoder, *flags, path, dest, "160"], capture_output=True, text=True)
    if result.returncode:
        raise RuntimeError(f"{c.key}: {result.stderr.strip()}")
    (dest / "encoder.log").write_text(result.stdout)


def encode(encoder, inputs, out, jobs):
    out.mkdir(parents=True, exist_ok=True)
    with ThreadPoolExecutor(jobs) as pool:
        list(pool.map(lambda c: encode_case(c, encoder, inputs, out), cases()))
    errors = {}
    for mode, name, rate, required in [
        ("simple", "noise5", 0, 8322),
        ("simple", "event15", 128, 847),
        ("aspx", "event15", 128, 867),
    ]:
        with tempfile.TemporaryDirectory(dir=out) as temp:
            flags = ["--cbr", str(rate)] if rate else []
            result = subprocess.run(
                [encoder, MODES[mode], *flags, "--bands", "23", inputs / name / "scene.txt", temp, "160"],
                capture_output=True,
                text=True,
            )
            error = result.stderr.strip()
            assert result.returncode == 1 and not list(Path(temp).iterdir()), (mode, name, error)
            if rate:
                assert "frame 2" in error and "683" in error and str(required) in error, error
            else:
                assert "75" in error and str(required) in error and "8192" in error, error
            errors[f"{name}-{mode}-{rate}"] = error
    save(out / "rejections.json", errors)
    print(f"{len(cases())} 条正例，{len(errors)} 条负例", flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    generate = commands.add_parser("prepare")
    generate.add_argument("m6", type=Path)
    generate.add_argument("inputs", type=Path)
    code = commands.add_parser("encode")
    code.add_argument("encoder", type=Path)
    code.add_argument("inputs", type=Path)
    code.add_argument("out", type=Path)
    code.add_argument("--jobs", type=int, default=3)
    args = parser.parse_args()
    if args.command == "prepare":
        save(args.inputs.parent / "input-hashes.json", prepare(args.m6.resolve(), args.inputs.resolve()))
    else:
        encode(args.encoder.resolve(), args.inputs.resolve(), args.out.resolve(), args.jobs)
