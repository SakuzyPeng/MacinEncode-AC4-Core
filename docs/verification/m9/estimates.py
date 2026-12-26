"""按实际对象 PCM 检验指定配置的内置预测。验证输入只取开发集和单独的探针。"""

import argparse
import re
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from tempfile import TemporaryDirectory

import numpy as np
from audit import Spec, minimum, save
from extensions import band_input, snr
from materials import materialize, scenes
from measure import Tools, encode_both, validate
from routing import scene


def quality(log, length):
    match = re.search(
        r"estimated SNR \(dB\) samples=(\d+) minimum=(\S+) mean=(\S+) objects=\[([^\]]+)\]", log
    )
    assert match and int(match[1]) == length, log
    values = [None if s == "silent" else float(s) for s in match[4].split(",")]
    real = [x for x in values if x is not None]
    if real:
        assert abs(float(match[2]) - min(real)) < 1e-8
        assert abs(float(match[3]) - sum(real) / len(real)) < 1e-8
    else:
        assert match[2] == match[3] == "silent"
    return values


def errors(voices, objects, estimates):
    actual = []
    for v, z, pred in zip(voices, objects, estimates, strict=True):
        if not np.any(v.signal) or v.gain == "-inf":
            assert pred is None
            actual.append(None)
        else:
            assert pred is not None
            actual.append(snr(np.asarray(v.signal, dtype="<f4").astype(float), z.astype(float)))
    return actual, max(
        (abs(p - q) for p, q in zip(estimates, actual, strict=True) if p is not None), default=0.0
    )


def check(tools, work, width, kind, profile, rate):
    if kind == "mixed":
        voices = scenes("development", 15)
    elif kind in ("high", "broad", "missing"):
        voices = band_input(width, kind)
    else:
        voices = scene(width, kind)[0]
    opts = [
        "--estimate-quality",
        "--core-channels",
        str(width),
        "--cbr",
        str(rate),
        "--bands",
        "7",
        "--sparse",
    ]
    if profile in ("aspx", "both"):
        opts += ["--aspx"]
    if profile in ("wet", "both"):
        opts += ["--decorrelators", "3", "--smoothing", "3", "--two-points"]
    if profile == "routed":
        opts += ["--adaptive-downmix", "--refine-with-fill", "--reduce-bands"]
    spec = Spec(
        width,
        len(voices),
        minimum(width, len(voices)),
        mode="aspx" if "--aspx" in opts else "simple",
        rate=rate,
        bands=7,
    )
    with TemporaryDirectory(dir=work) as td:
        tmp = Path(td)
        path = materialize(tmp / "input", voices)
        log, files = encode_both(tools, path, tmp, opts)
        assert files, (opts, log)
        length = len(voices[0].signal)
        row, (_, decoded), _ = validate(tools, spec, files, log, tmp, length, playback=False)
        predicted = quality(log, length)
        real, gap = errors(voices, decoded, predicted)
        assert gap < 1e-4, (width, kind, profile, gap)
        row.update(predicted=predicted, measured=real, max_error_db=gap)
    return f"{width}-{kind}-{profile}-{rate}", row


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    for name in ["encoder", "linux", "probe", "cold", "work", "output"]:
        p.add_argument(name, type=lambda x: Path(x).resolve())
    p.add_argument("--jobs", type=int, default=4)
    a = p.parse_args()
    tools = Tools(a.encoder, a.linux, a.probe, a.cold)
    cases = [
        (n, scene_name, opts, 256)
        for n in (5, 7, 9, 11)
        for scene_name in ("mixed", "jump", "noise-weak")
        for opts in ("base", "aspx", "wet", "both", "routed")
    ]
    cases.extend((n, band, "aspx", 1500) for n in (5, 7, 9, 11) for band in ("high", "missing", "broad"))
    with ThreadPoolExecutor(a.jobs) as pool:
        out = dict(pool.map(lambda case: check(tools, a.work, *case), cases))
    save(a.output, out)
