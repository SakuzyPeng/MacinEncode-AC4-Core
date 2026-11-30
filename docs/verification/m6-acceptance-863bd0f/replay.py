"""ADR-0011 第 6 条。prepare 生成一份公共输入，两平台分别 encode，再在有独立解码器的机器核对。"""

import argparse
import hashlib
import importlib.util
import json
import subprocess
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass
from pathlib import Path


HERE = Path(__file__).resolve().parent
VERIFICATION = HERE.parent
REGRESSION = VERIFICATION / "m5-acceptance-66e08f5"
PROBE = VERIFICATION / "m6-rate-probe-1cd980e"
MODES = {"simple": "--dynamic-core", "aspx": "--aspx"}
FULLBAND = {"anchors": 5, "panned-45-pair": 2, "event15": 15}


def load_module(name, path):
    spec = importlib.util.spec_from_file_location(name, path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def sha(data):
    return hashlib.sha256(data).hexdigest()


def save(path, value):
    path.write_text(json.dumps(value, ensure_ascii=False, indent=2, allow_nan=False) + "\n")


@dataclass(frozen=True)
class Case:
    scene: str
    mode: str
    rate_bps: int
    objects: int
    samples: int
    group: str
    ceiling: int = 160

    @property
    def key(self):
        rate = str(self.rate_bps // 1000) if self.rate_bps % 1000 == 0 else f"{self.rate_bps}bps"
        return f"{self.scene}-{self.mode}-{rate}"

    @property
    def lfe(self):
        return self.scene.endswith("-lfe")

    def scene_path(self, work):
        source = "scenes" if self.group == "nonbinding" else "noise"
        if self.group in ("ceiling", "first"):
            source = "bounds"
        return work / source / (self.scene + ".txt")


def cases():
    for name, count in FULLBAND.items():
        for suffix in ("", "-lfe"):
            for mode in MODES:
                for rate in (768000, 1500000):
                    yield Case(name + suffix, mode, rate, count, 48000, "nonbinding")
    for count in (5, 15):
        for mode in MODES:
            for rate in (128000, 256000, 768000, 1500000):
                yield Case(f"noise{count}", mode, rate, count, 196608, "noise")
    yield Case("noise5-lfe", "aspx", 768000, 5, 196608, "lfe")
    yield Case("single-left", "simple", 128000, 1, 2048, "ceiling", 255)


def prepare_bounds(work):
    noise = load_module("m6_probe", PROBE / "probe.py")
    registered = json.loads((PROBE / "results.json").read_text())["inputs"]
    src = work / "noise"
    for filename, expected in {**registered["scene_sha256"], **{
        key: registered[key] for key in ("pink-1.wav", "lfe-60.wav")
    }}.items():
        assert sha((src / filename).read_bytes()) == expected, filename
    pink = noise.read_float32(src / "pink-0.wav")
    bounds = work / "bounds"
    bounds.mkdir()
    scene = (src / "noise15.txt").read_text()
    for i in range(15):
        values = noise.read_float32(src / f"pink-{i}.wav")
        shift = i * noise.SHIFT
        assert values == pink[shift:] + pink[:shift], i
        noise.write_float32(bounds / f"crop-{i}.wav", values[6979:6979 + 2048])
        scene = scene.replace(f"pink-{i}.wav", f"crop-{i}.wav")
    (bounds / "crop.txt").write_text(scene)
    noise.write_float32(bounds / "single-left.wav", pink[:2048])
    (bounds / "single-left.txt").write_text("object single-left.wav\nposition -1 1 0\ngain 0\n")


def prepare(work, signals):
    work.mkdir(parents=True, exist_ok=True)
    old = load_module("m5_replay", REGRESSION / "replay.py")
    noise = load_module("m6_probe", PROBE / "probe.py")
    registered = json.loads((PROBE / "results.json").read_text())["inputs"]
    assert sha((signals / noise.PINK).read_bytes()) == registered[noise.PINK]
    old.prepare(signals, work / "scenes")
    old.check_inputs(work / "scenes")
    noise.prepare(signals, work / "noise")
    prepare_bounds(work)


def encode(encoder, work, target, jobs):
    target.mkdir(parents=True)

    def one(case):
        output = target / case.key
        output.mkdir()
        assert case.rate_bps % 1000 == 0
        command = [encoder, MODES[case.mode], "--cbr", str(case.rate_bps // 1000), case.scene_path(work),
                   output, str(case.ceiling)]
        result = subprocess.run(command, text=True, capture_output=True, timeout=240)
        if result.returncode:
            raise RuntimeError(f"{case.key}: {result.stderr.strip()}")
        (output / "encoder.log").write_text(result.stdout)
        return case.key

    with ThreadPoolExecutor(jobs) as pool:
        for name in pool.map(one, cases()):
            print(name, flush=True)
    fixed = target / "noise5-lfe-aspx-fixed"
    fixed.mkdir()
    subprocess.run([encoder, "--aspx", work / "noise/noise5-lfe.txt", fixed, "160"], check=True)


def write_records(driver, work, jobs):
    directory = work / "records"
    directory.mkdir()

    def one(case):
        with (directory / case.key).open("wb") as output:
            subprocess.run([driver, case.mode, str(case.rate_bps), str(case.ceiling),
                            case.scene_path(work)], stdout=output, check=True)

    with ThreadPoolExecutor(jobs) as pool:
        list(pool.map(one, cases()))
    with (work / "crop-complete.record").open("wb") as output:
        subprocess.run([driver, "simple", "113250", "160", work / "bounds/crop.txt"], stdout=output, check=True)


def boundary(driver, work, platform):
    from tempfile import TemporaryDirectory

    dest = work / ("prefix" if platform == "mac" else "prefix-linux")
    dest.mkdir()
    scene = work / "bounds/crop.txt"
    subprocess.run([driver, "simple", "113250", "160", scene, dest], check=True)
    with TemporaryDirectory(dir=work) as tmp:
        result = subprocess.run([driver, "simple", "113100", "160", scene, tmp], capture_output=True, text=True)
        assert result.returncode == 1 and not list(Path(tmp).iterdir())
        assert result.stderr.strip() == "ConstantRateBudgetExceeded { frame: 0, budget_bytes: 603, required_bytes: 604 }"
        (work / f"negative-{platform}.txt").write_text(result.stderr)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="action", required=True)
    p = commands.add_parser("prepare")
    p.add_argument("signals", type=Path)
    p.add_argument("work", type=Path)
    e = commands.add_parser("encode")
    e.add_argument("encoder", type=Path)
    e.add_argument("work", type=Path)
    e.add_argument("target", type=Path)
    e.add_argument("--jobs", type=int, default=2)
    m = commands.add_parser("records")
    m.add_argument("driver", type=Path)
    m.add_argument("work", type=Path)
    m.add_argument("--jobs", type=int, default=2)
    b = commands.add_parser("boundary")
    b.add_argument("driver", type=Path)
    b.add_argument("work", type=Path)
    b.add_argument("platform", choices=["mac", "linux"])
    args = parser.parse_args()
    if args.action == "prepare":
        prepare(args.work.resolve(), args.signals.resolve())
    elif args.action == "encode":
        encode(args.encoder.resolve(), args.work.resolve(), args.target.resolve(), args.jobs)
    elif args.action == "records":
        write_records(args.driver.resolve(), args.work.resolve(), args.jobs)
    else:
        boundary(args.driver.resolve(), args.work.resolve(), args.platform)
