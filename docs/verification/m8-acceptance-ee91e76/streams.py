"""M8 的正式编码矩阵。相同命令只运行一次，预算拒绝单列。输入流和音频均不入库。"""

import argparse
import hashlib
import itertools
import json
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass
from fractions import Fraction
from pathlib import Path
import re
import subprocess

import numpy as np
import soundfile as sf

ROOT = Path(__file__).resolve().parents[3]
HOP = 2048
FLAGS = {"q": "--coarse", "p": "--two-points", "r": "--reduce-bands", "f": "--refine-with-fill"}
ANCHORS = ["-1 1", "1 1", "0 1", "-1 0", "1 0"]
NOISE20_EXTRA = ["-15/31 -1", "15/31 -1", "-1 -15/31", "1 -15/31", "0 15/31"]


def sha(data):
    return hashlib.sha256(data).hexdigest()


def save(path, data):
    path.write_text(json.dumps(data, ensure_ascii=False, indent=1, allow_nan=False) + "\n")


def inputs(work, previous):
    root = work / "inputs"
    root.mkdir(parents=True)
    for name in ["noise5", "noise15", "anchors", "event5", "event15", "shared"]:
        (root / name).symlink_to(previous / name, target_is_directory=True)
    for name in [
        "pair",
        "onset",
        "jump15",
        "noise20",
        "short5",
        "short15",
        *(f"tone{n}" for n in range(15, 21)),
    ]:
        folder = root / name
        folder.mkdir()
        count = (
            int(name[4:])
            if name.startswith("tone")
            else dict(pair=3, onset=2, jump15=15, noise20=20, short5=5, short15=15)[name]
        )
        lines = []
        n = 34816 if name.startswith("tone") else 6144 if name.startswith("short") else 196608
        noise = (previous / "noise15/scene.txt").read_text().splitlines()
        pos = [" ".join(line.split()[1:3]) for line in noise if line.startswith("position")]
        for i in range(count):
            file = folder / f"o{i}.wav"
            xy = ANCHORS[i % 5] if name.startswith("tone") else pos[i] if i < 15 else NOISE20_EXTRA[i - 15]
            if name.startswith("tone"):
                t = np.arange(n) / 48000
                sf.write(file, 0.014 * np.sin(2 * np.pi * (375 + 187.5 * i) * t), 48000, subtype="PCM_16")
            elif i >= 15:
                data, rate = sf.read(previous / "noise15/pink-0.wav", dtype="float32")
                sf.write(file, np.roll(data, -(13107 // 2 + (i - 15) * 13107)), rate, subtype="FLOAT")
            else:
                src = previous / f"noise15/pink-{i}.wav"
                if name.startswith("short") or (name == "onset" and i == 1):
                    data, rate = sf.read(src, dtype="float32")
                    if name == "onset":
                        data[: n // 2] = 0
                    sf.write(file, data[:n], rate, subtype="FLOAT")
                else:
                    file.symlink_to(src)
            if name in ("pair", "onset"):
                xy = "0 1" if i < 2 else "-1 1"
            lines += [f"object {file.name}", f"position {xy} 0", "gain 0"]
            if name == "jump15" and list(map(Fraction, xy.split())) != [0, 0]:
                mirror = " ".join(str(-Fraction(v)) for v in xy.split())
                lines += [
                    f"event {at} 0 position {mirror if k % 2 == 0 else xy} 0"
                    for k, at in enumerate(range(288, n, HOP))
                ]
        scene = "\n".join(lines) + "\n"
        (folder / "scene.txt").write_text(scene)
        if n == 196608:
            (folder / "low.wav").symlink_to(previous / "noise15/low.wav")
        else:
            t = np.arange(n) / 48000
            sf.write(folder / "low.wav", 0.1 * np.sin(2 * np.pi * 60 * t), 48000, subtype="FLOAT")
        (folder / "with-low.txt").write_text(scene + "lfe low.wav\n")


@dataclass(frozen=True)
class Case:
    scene: str
    mode: str = "simple"
    rate: int = 0
    bands: int = 23
    lfe: bool = False
    options: str = ""
    linked: bool = False
    level: int = 0

    @property
    def key(self):
        return f"{self.scene}-{self.mode}{'-lfe' if self.lfe else ''}-{self.rate}-b{self.bands}-{self.options or 'base'}-{'n24' if self.linked else 'n1'}-m{self.level}"

    @property
    def objects(self):
        if self.scene.startswith("tone"):
            return int(self.scene[4:])
        return dict(
            noise5=5,
            noise15=15,
            jump15=15,
            noise20=20,
            event15=15,
            event5=5,
            anchors=5,
            short5=5,
            short15=15,
            slice15=15,
            shared=2,
            pair=3,
            onset=2,
        )[self.scene]

    @property
    def samples(self):
        if self.scene.startswith("tone"):
            return 34816
        if self.scene.startswith("short") or self.scene == "slice15":
            return 6144
        if self.scene in ("event5", "event15", "shared", "anchors"):
            return 48000
        return 196608

    def flags(self):
        flags = ["--aspx" if self.mode == "aspx" else "--dynamic-core", "--bands", str(self.bands)]
        if self.rate:
            flags.extend(["--cbr", str(self.rate)])
        if self.linked:
            flags += ["--iframe-interval", "24", "--time-diff", "--oamd-reuse"]
        if self.level:
            flags.extend(["--md-compat", str(self.level)])
        for token in self.options.split("+") if self.options else ():
            if token[0] == "w":
                flags.extend(["--decorrelators", token[1:]])
            elif token[0] == "s":
                flags.extend(["--smoothing", token[1:]])
            else:
                flags.append(FLAGS[token])
        return flags


def matrix():
    cases = {}

    def add(stage, c):
        cases.setdefault(c, set()).add(stage)

    # 固定量化的核心、A-SPX、LFE 与 OAMD 不变；零 wet、锚点带数约简也应逐样本相同。
    for mode, lfe in itertools.product(("simple", "aspx"), (False, True)):
        for scene in ("anchors", "event5"):
            for option, stage in [("", 1), ("q", 1), ("p", 2), ("w2", 3), ("r", 4)]:
                add(stage, Case(scene, mode, lfe=lfe, options=option))
    for scene, mode, rate in itertools.product(
        ("noise15", "shared", "event5"), ("simple", "aspx"), (128, 256)
    ):
        for opt in ("", "q"):
            add(1, Case(scene, mode, rate, options=opt))
    for scene, rate in itertools.product(("jump15", "event5"), (0, 256, 768)):
        for opt in ("", "p"):
            add(2, Case(scene, rate=rate, options=opt))
    for scene in ("pair", "noise15", "event15"):
        for rate in (0, 256, 768) if scene == "pair" else (256, 768):
            for k in range(4) if scene == "pair" else (0, 1, 3):
                add(3, Case(scene, rate=rate, options=f"w{k}" if k else ""))
    for scene, mode, p, r in itertools.product(
        ("noise5", "noise15", "short5", "short15", "anchors", "event15"),
        ("simple", "aspx"),
        ("", "p"),
        ("", "r"),
    ):
        add(4, Case(scene, mode, lfe=scene == "event15", options="+".join(filter(None, [p, r])), linked=True))
    for scene, rate, n in itertools.product(
        ("noise15", "shared", "event15", "onset"), (0, 256, 768), (0, 1, 3, 7, 15)
    ):
        add(5, Case(scene, rate=rate, options=f"s{n}" if n else "", linked=True))
    # 入口矩阵另含两个数据点、粗量化、wet 与平滑的组合。
    for option, stage in [("q", 1), ("p", 2), ("q+p+w2+s7", 3), ("p+r", 4), ("s7", 5)]:
        add(stage, Case("pair", "aspx", 256, 7, True, option, True))
    for n in (15, 16, 17, 18, 19, 20):
        for level in {15: (1, 3, 4, 7), 16: (0,), 17: (0,), 18: (0, 4), 19: (0, 4), 20: (0, 4)}[n]:
            add(6, Case(f"tone{n}", level=level))
        for lfe, rate in itertools.product((False, True), (0, 768)):
            add(6, Case(f"tone{n}", "aspx", rate, 7, lfe, linked=True))
    for mode, lfe, rate, option in itertools.product(
        ("simple", "aspx"), (False, True), (128, 256, 768, 1500), ("", "f")
    ):
        add(7, Case("noise5", mode, rate, 7, lfe, option, True))
    for scene, rate, option in itertools.product(("noise15", "noise20"), (128, 256, 768, 1500), ("", "f")):
        add(7, Case(scene, rate=rate, bands=7, options=option, linked=True))
    return cases


def supplements():
    cases = {}

    def add(stage, c):
        cases.setdefault(c, set()).add(stage)

    for mode, scene, bands in [("aspx", "noise15", 3), ("simple", "slice15", 7)]:
        for p, r in itertools.product(("", "p"), ("", "r")):
            add(4, Case(scene, mode, bands=bands, options="+".join(filter(None, [p, r])), linked=True))
    for opt in ("", "p"):
        add(2, Case("jump15", "aspx", bands=3, options=opt, linked=True))
        add(2, Case("jump15", rate=256, bands=7, options=opt))
    for strength in (0, 1, 3, 7, 15):
        add(5, Case("noise15", "aspx", bands=3, options=f"s{strength}" if strength else "", linked=True))
    for rate, opt in itertools.product((128, 256, 768, 1500), ("", "f")):
        add(7, Case("noise20", rate=rate, bands=7, options=opt, linked=True, level=4))
    for opt in ("q+p+w2+s7", "q+p+w2+s7+f"):
        add(7, Case("pair", "aspx", 256, 7, True, opt, True))
    return cases


def prepare_slice(work):
    root = work / "inputs"
    folder = root / "slice15"
    folder.mkdir(exist_ok=True)
    (folder / "scene.txt").write_text((root / "noise15/scene.txt").read_text())
    for wav in (root / "noise15").glob("pink-*.wav"):
        x, rate = sf.read(wav, dtype="float32")
        sf.write(folder / wav.name, x[2048:8192], rate, subtype="FLOAT")


def encode(c, work, encoder, platform):
    dest = work / platform / c.key
    record = dest / "result.json"
    if record.exists():
        return json.loads(record.read_text())
    dest.mkdir(parents=True, exist_ok=True)
    scene = work / "inputs" / c.scene / ("with-low.txt" if c.lfe else "scene.txt")
    run = subprocess.run([encoder, *c.flags(), scene, dest, "160"], capture_output=True, text=True)
    if run.returncode:
        err = run.stderr.strip()
        if not re.search(r"(8192 bytes|constant-rate budget|8192-byte)", err):
            raise RuntimeError((c.key, err))
        result = dict(rejected=err)
    else:
        result = dict(
            hashes={
                p.suffix: sha(p.read_bytes())
                for p in sorted(dest.glob("*.?*"))
                if p.suffix in (".ac4", ".mp4")
            }
        )
        assert set(result["hashes"]) == {".ac4", ".mp4"}
        (dest / "encoder.log").write_text(run.stdout + run.stderr)
    save(record, result)
    return result


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("action", choices=["prepare", "mac", "linux"])
    p.add_argument("work", type=lambda s: Path(s).resolve())
    p.add_argument(
        "source", type=lambda s: Path(s).resolve(), help="prepare 取 M7-1 输入目录，其他动作取对应平台例程"
    )
    p.add_argument("--jobs", type=int, default=3)
    p.add_argument("--supplement", action="store_true")
    a = p.parse_args()
    if a.action == "prepare":
        if a.supplement:
            prepare_slice(a.work)
        else:
            inputs(a.work, a.source)
    else:

        def run(c):
            result = encode(c, a.work, a.source, a.action)
            if a.action == "linux" and (mac := a.work / "mac" / c.key / "result.json").exists():
                assert result == json.loads(mac.read_text()), c.key
            print(c.key, "rejected" if "rejected" in result else "ok", flush=True)

        with ThreadPoolExecutor(a.jobs) as pool:
            list(pool.map(run, supplements() if a.supplement else matrix()))
