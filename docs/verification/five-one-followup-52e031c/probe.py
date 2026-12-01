"""在公开 5.1 编码器上重建 ADR-0005 的 LFE 向量，补测相位、短片与部分尾帧。"""

import argparse
import json
from pathlib import Path
import re
import struct
import subprocess
import sys
from tempfile import TemporaryDirectory

import numpy as np
import soundfile as sf

from reference import HOP, RATE, precheck, quality, references

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parents[2] / "tools"))
from check_m2_short_timing import decode

sys.path.insert(0, str(HERE.parent / "m6-acceptance-863bd0f"))
from replay import save, sha
from structure import FILL, demux

HISTORY = json.loads((HERE.parent / "five-one-audio-1ba0292.json").read_text())
DELAYS = {"drp": 3392, "lib": 2625}
CAPS = (136, 160)


def write_pcm(path, pcm):
    # 与历史 WAV 相同的 WAVEFORMATEXTENSIBLE、0x3F 声道掩码和 float32 载荷。
    assert pcm.ndim == 2 and pcm.shape[1] == 6
    data = pcm.astype("<f4").tobytes()
    fmt = struct.pack("<HHIIHHHHI", 65534, 6, RATE, RATE * 24, 24, 32, 22, 32, 0x3F)
    fmt += bytes.fromhex("0300000000001000800000aa00389b71")
    body = b"WAVEfmt " + struct.pack("<I", len(fmt)) + fmt + b"data" + struct.pack("<I", len(data)) + data
    path.write_bytes(b"RIFF" + struct.pack("<I", len(body)) + body)


def lfe_only(x):
    pcm = np.zeros((len(x), 6), dtype="<f4")
    pcm[:, 3] = x
    return pcm


def encode(examples, wav, cap):
    return subprocess.run([examples / "five_one_encode", wav, wav.parent, str(cap)],
                          capture_output=True, text=True, timeout=60)


def lib_pcm(libre, media, edits=False):
    flags = ["-f", "ac4"] if media.suffix == ".ac4" else ([] if edits else ["-ignore_editlist", "1"])
    cmd = [libre, "-nostdin", "-v", "error", "-xerror", *flags, "-i", media,
           "-map", "0:a:0", "-c:a", "pcm_f32le", "-f", "f32le", "pipe:1"]
    result = subprocess.run(cmd, capture_output=True, check=True, timeout=60)
    assert not result.stderr, result.stderr
    pcm = np.frombuffer(result.stdout, dtype="<f4").reshape(-1, 6)
    assert np.isfinite(pcm).all()
    return pcm


def render(path):
    return decode("drp", path, path.parent / "render.wav", "default")


def native_program(pcm, decoder, n):
    start = DELAYS[decoder]
    program = pcm[start:start + n]
    assert len(program) == n and not program[:, [0, 1, 2, 4, 5]].any()
    return program[:, 3].astype(float) / (32768 if decoder == "drp" else 1)


def measured(examples, libre, wav, cap, x, mixed, rejected, historical):
    ac4, mp4 = (wav.with_suffix(ext) for ext in (".ac4", ".mp4"))
    result = encode(examples, wav, cap)
    if rejected is not None:
        match = re.search(r"the LFE input of frame (\d+) has", result.stderr)
        assert result.returncode and match and int(match[1]) == rejected, result.stderr
        assert not ac4.exists() and not mp4.exists()
        return {"rejected_frame": rejected}
    assert result.returncode == 0, result.stderr
    raw = FILL.raw_packets(ac4.read_bytes())
    assert raw == demux(mp4, mp4.read_bytes())
    assert len(raw) == (DELAYS["drp"] + len(x) + HOP - 1) // HOP
    hashes = {"ac4_sha256": sha(ac4.read_bytes()), "mp4_sha256": sha(mp4.read_bytes())}
    if historical:
        assert hashes == HISTORY["macos_linux_vectors"][historical][str(cap)]
    drp, lib = render(ac4), lib_pcm(libre, ac4)
    edited = render(mp4)
    assert np.array_equal(edited, drp[3392:3392 + len(x)])
    assert len(lib) == len(raw) * HOP and np.array_equal(lib, lib_pcm(libre, mp4))
    scores = {}
    for name, pcm in (("drp", drp), ("lib", lib)):
        y = native_program(pcm, name, len(x))
        original = quality(x, x, y)
        if historical:
            old = HISTORY["lfe_scores"][historical][str(cap)][name]
            actual = [original[key] for key in ("overall_db", "minimum_db", "median_db")]
            np.testing.assert_allclose(actual, old["snr_db"], atol=0.0051, rtol=0)
            np.testing.assert_allclose(original["band_range_db"], list(map(float, old["band_range"])),
                                       atol=0.0051, rtol=0)
            assert abs(original["steady_rms_db"] - old["steady_gain_db"]) < 1e-6
            assert (not original["failures"]) == old["passed"]
        scores[name] = dict(original=original, boundary_reference=quality(x, mixed, y))
    return dict(**hashes, frames=len(raw), drp_mp4_equals_program=True,
                lib_ignore_edits_equals_sync=True, inactive_nonzero=0, scores=scores)


def cosine(n, hz=300, phase=0):
    return 10 ** (-6 / 20) * np.cos(2 * np.pi * hz * (np.arange(n) + 0.5) / RATE + phase)


def tapered(x):
    fade = np.sin(np.linspace(0, np.pi / 2, HOP)) ** 2
    x = x.copy()
    x[:HOP] *= fade
    x[-HOP:] *= fade[::-1]
    return x


def inputs(examples, work):
    signals = work / "signals"
    signals.mkdir()
    subprocess.run([examples / "m1_signals", signals], capture_output=True, check=True)

    def standard(name):
        x, rate = sf.read(signals / (name + ".wav"), dtype="float64")
        assert rate == RATE and x.ndim == 1
        return x

    for hz, db in ((60, 10), (200, 6), (300, 6)):
        x = 10 ** (-db / 20) * np.sin(2 * np.pi * hz * np.arange(98304) / RATE)
        yield f"tapered-{hz}", tapered(x), f"LFE__sine_{hz}hz_m{db:02d}dbfs_tapered"
    yield "100", standard("sine_100hz_m06dbfs"), "LFE__sine_100hz_m06dbfs"
    yield "997", standard("sine_997hz_m06dbfs"), "LFE__reject_997hz"
    pink = standard("pink_noise_rms_m20db")
    freq = np.fft.rfftfreq(len(pink), 1 / RATE)
    spec = np.fft.rfft(pink)
    spec[(freq < 20) | (freq > 250)] = 0
    low = tapered(np.fft.irfft(spec, n=len(pink)))
    yield "pink", low * (0.1 / np.sqrt(np.mean(low ** 2))), "LFE__pink_20_250hz_rms_m20db"
    x = cosine(50 * HOP)
    yield "cos-300", x, "LFE__cosine_300hz_m06dbfs_even"
    yield "cos-300-fade", tapered(x), None
    quadrature = cosine(len(x), phase=np.pi / 2)
    yield "quadrature-300", quadrature, None
    yield "quadrature-300-fade", tapered(quadrature), None
    for n in (80, 160, HOP - 1, HOP, HOP + 1, 5 * HOP - 1, 5 * HOP, 5 * HOP + 1, 5 * HOP + 80):
        yield f"cos-300-n{n}", cosine(n), None
    # 3392 + N 在余数 704 时恰好落在帧边界，705 时需多排空一帧。固定 68 个整周期。
    for tail in (703, 704, 705):
        n = 5 * HOP + tail
        yield f"68-cycles-n{n}", cosine(n, 68 * RATE / n), None


def probe(examples, libre, work):
    rows = {}
    for name, signal, historical in inputs(examples, work):
        x = signal.astype("<f4").astype(float)
        check = precheck(x)
        mixed, edges = references(x)
        projection = {}
        for j in edges:
            frame = slice(j * HOP, (j + 1) * HOP)
            ratio = np.sum(x[frame] ** 2) / np.sum((mixed[frame] - x[frame]) ** 2)
            projection[j] = round(float(10 * np.log10(ratio)), 4)
        mid = slice(len(x) // 4, 3 * len(x) // 4)
        ref_level = 10 * np.log10(np.sum(mixed[mid] ** 2) / np.sum(x[mid] ** 2))
        caps = {}
        for cap in CAPS:
            with TemporaryDirectory(dir=work) as tmp:
                wav = Path(tmp) / "source.wav"
                write_pcm(wav, lfe_only(x))
                digest = sha(wav.read_bytes())
                if historical:
                    assert digest == HISTORY["macos_linux_vectors"][historical]["input_wav_sha256"]
                caps[cap] = measured(examples, libre, wav, cap, x, mixed, check["first_rejected"], historical)
        rows[name] = dict(samples=len(x), wav_sha256=digest, historical=historical,
                          precheck=check, boundary_frames=edges,
                          boundary_reference_middle_vs_original_db=round(float(ref_level), 6),
                          unquantized_28_lines_vs_input_db=projection, caps=caps)
    return rows


def run(function):
    parser = argparse.ArgumentParser(description=function.__doc__)
    for arg in ("examples", "librempeg", "out_json"):
        parser.add_argument(arg, type=Path)
    args = parser.parse_args()
    dest = args.out_json.resolve()
    with TemporaryDirectory(dir=dest.parent) as temp:
        rows = function(args.examples.resolve(), args.librempeg.resolve(), Path(temp))
    save(dest, rows)


if __name__ == "__main__":
    run(probe)
