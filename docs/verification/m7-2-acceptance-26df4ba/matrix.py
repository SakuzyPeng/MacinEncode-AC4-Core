"""ADR-0012 M7-2 的输入、编码矩阵与跨平台输出。"""

from dataclasses import dataclass, replace
from itertools import product
from pathlib import Path
import re
import subprocess
import sys

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "m7-1-b07e7f2"))
from cases import BANDS, MODES, SCENES, link_input

OBJECTS = {**SCENES, "aba": 1, "ramp": 1, "early5": 5, "control2": 2, "control3": 3}


@dataclass(frozen=True)
class Case:
    scene: str
    mode: str = "simple"
    lfe: bool = False
    kbps: int = 0
    bands: int = 23
    interval: int = 24
    sparse: bool = False
    absent: bool = False
    time: bool = True
    reuse: bool = True
    automatic: bool = False

    @property
    def objects(self):
        return OBJECTS[self.scene]

    @property
    def samples(self):
        if self.scene.startswith("noise"):
            return 196608
        return 40960 if self.scene == "transition" else 48000

    @property
    def key(self):
        options = "".join(c for c, enabled in zip("satr", (self.sparse, self.absent, self.time, self.reuse))
                          if enabled) or "plain"
        bands = "auto" if self.automatic else self.bands
        return f"{self.scene}-{self.mode}{'-lfe' if self.lfe else ''}-{self.kbps}-b{bands}-n{self.interval}-{options}"

    def explicit(self):
        return replace(self, sparse=False, absent=False, time=False, reuse=False, automatic=False)

    @property
    def budget_boundary(self):
        return self.scene == "event15" and self.kbps == 128 and self.bands == 23


def matrix():
    cases = []
    for mode, lfe in product(MODES, (False, True)):
        for rate in (128, 256, 768, 1500):
            cases.append(Case("noise15", mode, lfe, rate))
        cases.extend([
            Case("event5", mode, lfe, 0, interval=2),
            Case("event5", mode, lfe, 128, interval=2),
            Case("event15", mode, lfe, 256, 12, 5),
            Case("event15", mode, lfe, 768, 23, 24, sparse=True, absent=True),
            Case("transition", mode, lfe, 128, 7, sparse=True, absent=True),
            Case("aba", mode, lfe, 0, interval=6),
            Case("aba", mode, lfe, 128, interval=6),
            Case("ramp", mode, lfe, 128),
        ])
        for kbps, bands in product((128, 256, 768), (23, 12, 7)):
            for scene in ("noise15", "shared", "event5" if kbps == 128 else "event15"):
                cases.append(Case(scene, mode, lfe, kbps, bands))
        cases.extend(Case("event15", mode, lfe, 128, bands) for bands in (23, 12, 7))
        for bands, scene in product((23, 12, 7), ("anchors", "short-noise", "panned", "panned-solo")):
            cases.append(Case(scene, mode, lfe, bands=bands))
        if mode == "aspx":
            cases.append(Case("noise5", mode, lfe))
        if not lfe:
            cases.extend(Case("noise5", mode, lfe, rate) for rate in (128, 256, 768, 1500))
    # 稀疏、缺席、时间差分、OAMD 复用分别开关，固定核心的两种拓扑覆盖所有组合。
    for mode, lfe in [("simple", False), ("aspx", True)]:
        for s, a, t, r in product((False, True), repeat=4):
            cases.append(Case("transition", mode, lfe, 0, 7, 24, s, a, t, r))
    for bands in BANDS:
        cases.append(Case("transition", bands=bands, sparse=True, absent=True))
    for interval in (1, 2, 3, 4, 5, 24, 2**32 - 1):
        cases.append(Case("early5", interval=interval))
    for mode in MODES:
        for scene in ("noise15", "shared", "event5"):
            # 只有 FrameDependency::NONE 可命中已登记的自动档。
            cases.append(Case(scene, mode, False, 128, 7, 1, time=False, reuse=False, automatic=True))
            cases.append(Case(scene, mode, False, 128, 23, 24, automatic=True))
    return list(dict.fromkeys(cases))


def prepare(inputs, work):
    out = work / "scenes"
    for name in ("aba", "ramp", "early5"):
        dest = out / name
        dest.mkdir(parents=True)
        src = inputs / "event5"
        for wave in src.glob("*.wav"):
            link_input(wave, dest / wave.name)
        if name == "early5":
            scene = (src / "scene.txt").read_text().replace("event 2081 ", "event 1 ")
        elif name == "aba":
            scene = ("object anchor-0.wav\nposition -1 1 0\ngain -6\n"
                     "event 12416 0 position 1 1 0\nevent 12416 0 gain -12\n"
                     "event 12672 0 position -1 1 0\nevent 12672 0 gain -6\n")
        else:
            scene = "ramps r+1\nobject anchor-0.wav\nposition 0 1 0\ngain -inf\nevent 1999 600 gain -6\n"
        (dest / "scene.txt").write_text(scene)
        (dest / "with-low.txt").write_text(scene + "lfe low.wav\n")


class FrameBudgetError(RuntimeError):
    """编码器报告所有核心比例因子偏移均装不下本帧。"""


def encode(case, encoder, inputs, work, dest, env=None):
    dest.mkdir()
    base = work / "scenes" if case.scene in ("aba", "ramp", "early5") else inputs
    scene = base / case.scene / ("with-low.txt" if case.lfe else "scene.txt")
    flags = [MODES[case.mode], "--bands", "auto" if case.automatic else str(case.bands),
             "--iframe-interval", str(case.interval)]
    if case.kbps:
        flags += ["--cbr", str(case.kbps)]
    for enabled, flag in [(case.sparse, "--sparse"), (case.absent, "--absent"),
                          (case.time, "--time-diff"), (case.reuse, "--oamd-reuse")]:
        if enabled:
            flags.append(flag)
    result = subprocess.run([encoder, *flags, scene, dest, "160"], capture_output=True, text=True, env=env)
    if result.returncode:
        error = result.stderr.strip()
        if result.returncode == 1 and re.fullmatch(
            r"frame \d+ needs at least \d+ bytes at every scale factor offset, more than its \d+-byte constant-rate budget", error
        ):
            assert not list(dest.iterdir())
            raise FrameBudgetError(error)
        raise RuntimeError(f"{case.key}: {error}")
    (dest / "encoder.log").write_text(result.stdout)


def encode_trial(case, encoder, inputs, work, dest):
    encode(case, encoder, inputs, work, dest)
    if case.budget_boundary:
        probe = dest / "explicit-128"
        try:
            encode(case.explicit(), encoder, inputs, work, probe)
        except FrameBudgetError as error:
            probe.rmdir()
            (dest / "explicit-budget.txt").write_text(str(error))
        else:
            raise AssertionError(f"{case.key}: 应检出显式侧信息超预算")
