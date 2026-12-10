"""ADR-0014 两点脉冲开关和 ADR-0015 三个去相关滤波器的有声对照。"""

import argparse
import io
from pathlib import Path
import re
import subprocess
import sys
from tempfile import TemporaryDirectory
from types import SimpleNamespace

import numpy as np
import soundfile as sf
from scipy.signal import lfilter

from streams import ROOT, save
from readback import FILL, FIXES, frequency, read_stream
from check_m4_aspx import reference_tables
from gen_spec_tables import verified_bytes, load_documents, PART1_PDF

sys.path.insert(0, str(ROOT / "docs/verification/m3-followup-52e031c"))
from timing import gated_impulse


def bits(starts, centres, wet=()):
    # 单对象、单带、全部行存在、一步斜坡、各点只用 DF；输入为细量化索引。
    k = len(wet)
    head = (
        f"{k:03b}"
        + "1" * k
        + "1"
        + f"{len(starts):02b}"
        + "".join(f"{s:05b}000000" for s in starts)
        + "111001"
    )
    for point, centre in enumerate(centres):
        for ch in range(5):
            head += ("0" if point else "") + frequency("DRY", False, [centre if ch == 2 else 50])
        for q in wet:
            head += ("0" if point else "") + frequency("WET", False, [q])
    return head


def base(args, tmp, data):
    wav = tmp / "source.wav"
    sf.write(wav, data, 48000, subtype="PCM_16")
    scene = tmp / "in.txt"
    scene.write_text("object source.wav\nposition 0 1 0\n")
    subprocess.run([args.encoder, "--dynamic-core", scene, tmp, "136"], check=True, capture_output=True)
    raw = FILL.raw_packets((tmp / "in.ac4").read_bytes())
    entries = list(range(len(raw)))
    c = SimpleNamespace(
        objects=1, mode="simple", lfe=False, bands=23, level=1, rate=0, options="", linked=False, key="signal"
    )
    return read_stream(raw, entries, c, args.seek)


def decoded(args, tmp, fs, name, curves):
    packets = [f.with_parameters(f.dmx, b, f.umx) for f, b in zip(fs, curves, strict=True)]
    c = SimpleNamespace(
        objects=1, mode="simple", lfe=False, bands=1, level=1, rate=0, options="", linked=False, key=name
    )
    checks = read_stream(packets, list(range(len(fs))), c, args.seek)
    assert all(
        (x.core, x.dmx, x.umx, b) == (y.core, y.dmx, y.umx, y.dry.wire)
        for x, y, b in zip(fs, checks, curves, strict=True)
    )
    ac = tmp / (name + ".ac4")
    ac.write_bytes(b"".join(map(FILL.sync, packets)))
    FILL.FORGE = args.forge
    drp = FIXES.drp_pcm(ac, tmp, "objects")[:, 2].astype(float) / 32768
    FILL.iclforge(packets, tmp, 1)
    return drp, np.fromfile(tmp / "icl.ess", dtype="<f4").astype(float)


def timing(args, window):
    rows = []
    for slot in (7, 16, 31):
        # 各取靠近开与关的脉冲，不用有声侧的单一样本推断回切。
        for p in sorted({23552 + 64 * s + d for s in (slot, 32) for d in (0, 128)}):
            with TemporaryDirectory(dir=args.work) as wd:
                tmp = Path(wd)
                pcm = np.zeros(48000, dtype="<i2")
                pcm[p] = 16384
                fs = base(args, tmp, pcm)
                on = bits([0], [60])
                off = bits([0], [50])
                drp, forge = decoded(args, tmp, fs, "baseline", [on] * len(fs))
                peaks = np.array([drp[p + 3392], forge[p + 3361]])
                assert np.argmax(abs(drp)) == p + 3392 and np.argmax(abs(forge)) == p + 3361
                drp, forge = decoded(
                    args,
                    tmp,
                    fs,
                    "two",
                    [bits([0, slot], [50, 60]) if k == 12 else off for k in range(len(fs))],
                )
                measured = np.array([drp[p + 3392], forge[p + 3361]]) / peaks
                ref = gated_impulse(window, p, 0, 0, True)
                hypotheses = {
                    (start, end): (
                        gated_impulse(window, p, slot, 1, start) - gated_impulse(window, p, 32, 1, end)
                    )
                    / ref
                    for start in (True, False)
                    for end in (True, False)
                }
                rows.append(
                    dict(
                        slot=slot,
                        pulse=p,
                        drp=measured[0],
                        forge=measured[1],
                        predictions={f"{int(k[0])}{int(k[1])}": v for k, v in hypotheses.items()},
                    )
                )
    save(args.work / "timing.json", rows)


def filters():
    # 按本地规范清单校验 Part 1，再独立读取表 198–201。分母和倒序分子直接送入 IIR。
    import pypdf

    pdf = pypdf.PdfReader(io.BytesIO(verified_bytes(ROOT / "spec", load_documents(ROOT / "spec"), PART1_PDF)))
    text = "\n".join(pdf.pages[i].extract_text() for i in (234, 235))
    rows = re.findall(r"^k(\d) (\d+)\s*-\s*(\d+) (\d+) (\d+)\s*$", text, re.M)
    assert len(rows) == 3
    result = []
    for index, lo, hi, delay, order in rows:
        k = int(index)
        section = text.split(f"Table {199 + k}:")[1].split(f"Table {200 + k}:" if k < 2 else "5.7.7.4.3")[0]
        data = re.findall(r"^(\d+) (-?\d,\d{4}) (-?\d,\d{4}) (-?\d,\d{4})\s*$", section, re.M)
        assert len(data) == int(order) + 1
        coeff = np.array([[float(v.replace(",", ".")) for v in row[1:]] for row in data]).T
        result.append((int(lo), int(hi), int(delay), coeff))
    return result


def model(pcm, win, num_bands):
    lead = 32
    x = np.pad(pcm, (576 + lead, 1280))
    slots = np.lib.stride_tricks.sliding_window_view(x, 640)[::64, ::-1]
    folded = (slots * win).reshape(-1, 5, 128).sum(axis=1)
    sub = np.arange(num_bands) + 0.5
    n = 2 * np.arange(128)
    analysis = np.exp(1j * np.pi / 128 * np.outer(n - 1, sub))
    synthesis = np.exp(1j * np.pi / 128 * np.outer(sub, n - 255))
    q = folded @ analysis
    out = []
    for j in range(3):
        y = np.zeros_like(q)
        for lo, hi, delay, a in filters():
            sl = slice(lo, hi + 1)
            y[delay:, sl] = lfilter(a[j, ::-1], a[j], q[:-delay, sl], axis=0)
        z = (y @ synthesis).real / 64
        y = np.zeros((len(z), 64))
        for lag, weights in enumerate(win.reshape(10, 64)):
            half = lag % 2 * 64
            y[lag:] += z[: len(z) - lag, half : half + 64] * weights
        out.append(y.ravel()[lead + 577 : lead + 577 + len(pcm)])
    return out


def decorr(args, window):
    rows = []
    n = 2 * 48000
    keep = slice(16384, n - 8192)
    with TemporaryDirectory(dir=args.work) as wd:
        tmp = Path(wd)
        pcm = np.random.default_rng(48003).integers(-2048, 2049, n, dtype="<i2")
        fs = base(args, tmp, pcm)

        # 三条试验均写 K=3，仅一路 wet 非零，基线三路均零，核心、dry、OAMD 完全相同。
        def decode(name, w):
            drp, forge = decoded(args, tmp, fs, name, [bits([0], [60], w)] * len(fs))
            return [drp[3392 : 3392 + n], forge[3361 : 3361 + n]]

        dry = decode("zero", [20] * 3)
        predicted = [model(x, window, b) for x, b in zip(dry, (48, 64))]
        for idx in range(3):
            wet = [20] * 3
            wet[idx] = 27
            for name, x, z, expected in zip(
                ("DRP", "ICLForge"), dry, decode(f"wet{idx}", wet), predicted, strict=True
            ):
                u = x[keep]
                y = (z - x)[keep]
                proj = np.dot(u, y) / np.dot(u, u)
                residual = y - proj * u
                corrs = [float(np.corrcoef(residual, ref[keep])[0, 1]) for ref in expected]
                rows.append(
                    dict(
                        decoder=name,
                        decorrelator=idx,
                        models_D0_D1_D2=corrs,
                        strongest=int(np.argmax(corrs)),
                        expected=[0, 2, 1][idx],
                        raw_wet_dry_correlation=float(np.corrcoef(u, y)[0, 1]),
                        residual_to_dry_power=float(np.dot(residual, residual) / np.dot(u, u)),
                        unducked_prediction=(7 * 205 / 2048) ** 4,
                    )
                )
    save(args.work / "decorrelation.json", rows)


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("test", choices=["timing", "decorr"])
    for name in ["work", "encoder", "seek", "forge"]:
        p.add_argument(name, type=lambda x: Path(x).resolve())
    args = p.parse_args()
    (timing if args.test == "timing" else decorr)(args, reference_tables()[0])
