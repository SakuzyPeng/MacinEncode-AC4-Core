"""复查 noise5 的 Ls、节目第 3 帧、3981 Hz 频带，独立读回叠加块的量化谱。"""

import argparse
from dataclasses import replace
import json
from pathlib import Path
import shlex
import struct
import subprocess
from tempfile import TemporaryDirectory

import numpy as np
import soundfile as sf

from encode import HERE, M7, check_inputs
from audio import CENTERS, FRAME, render
from cases import Case, save, sha
from shared import read_track
from structure import FILL


def build_reader(build, out):
    # 使用 M6 已构建的 ICLForge 对象，只编译本次的读取器。
    rules = (build / "build.ninja").read_text().splitlines()
    cc = shlex.split(next(s.split(" = ", 1)[1] for s in rules if s.startswith("  command = ")))
    main, = (s.split(":")[0].removeprefix("build ") for s in rules if s.endswith("/forge-driver.cpp"))
    link, = (s.split(": link ")[1].split() for s in rules if s.startswith("build forge-probe:"))
    subprocess.run([*cc[:cc.index("-MMD")], HERE / "spectrum.cpp", *(build / p for p in link if p != main),
                    "-o", out], check=True)


def decoded_lines(reader, frames):
    packets = bytearray()
    for k in (3, 4):
        _, _, (audio, _), _ = FILL.split(frames[k], "simple", k)
        size, more = divmod(int.from_bytes(audio[:2], "big"), 2)
        assert not more
        packets.extend(struct.pack(">H", size) + audio[2:2 + size])
    output = subprocess.run([reader], input=packets, capture_output=True, check=True)
    rows = {}
    for k, line in zip((3, 4), output.stdout.splitlines(), strict=True):
        values = np.fromstring(line.decode(), dtype=int, sep=" ")
        rows[k] = int(values[0]), int(values[1]), np.pad(values[2:], (0, FRAME + 2 - len(values)))
    return rows


def input_spectra(pcm, indices):
    # 独占 Ls 的输入用长块 KBD 窗和直接余弦求和，对照 TS103190-1:v1.4.1:5.5.2、5.5.3。
    p = np.linspace(-1, 1, FRAME + 1)
    kernel = np.i0(3 * np.pi * np.sqrt(1 - p * p))
    half = np.sqrt(kernel.cumsum()[:-1] / kernel.sum())
    window = np.r_[half, half[::-1]]
    phase = (np.arange(2 * FRAME) + 0.5 + FRAME / 2) * np.pi / FRAME
    basis = 2 * np.cos(np.outer(indices + 0.5, phase)) * window
    return {k: basis @ (32768 * pcm[(k - 1) * FRAME:(k + 1) * FRAME]) for k in (3, 4)}


def quantize(lines, sfactor):
    target = np.abs(lines) / 2**((sfactor - 100) / 4)
    lower = np.floor(target**0.75).astype(int)
    values = lower + ((target - lower**(4 / 3)) > ((lower + 1)**(4 / 3) - target))
    return np.sign(lines).astype(int) * values


def band_power(window):
    bins = np.fft.rfftfreq(FRAME, 1 / 48000)
    power = abs(np.fft.rfft(window * np.hanning(FRAME + 1)[:-1]))**2
    return np.array([power[(bins >= c * 10**-0.05) & (bins < c * 10**0.05)].sum() for c in CENTERS])


def swap_left_surround(work, reader, seek, tmp):
    # noise5 的五个对象独占五列。在原帧中只替换 Ls 的 sf_info 和 sf_data。
    tracks = {}
    for rate in (128, 256):
        c = Case("noise5", "simple", False, rate, 23)
        folder = work / c.key / "uniform"
        raws, frames, _ = read_track(c, folder, seek)
        tracks[rate] = raws, frames, decoded_lines(reader, raws)
    raw, base, original = tracks[128]
    _, donor, finer = tracks[256]
    packets = list(raw)
    iso = (work / "noise5-simple-128-b23/uniform/scene.mp4").read_bytes()
    fills = {}
    for k in (3, 4):
        a, b = base[k], donor[k]
        assert a.dry == b.dry
        assert all(f.core[:4] == "0001" and f.core[10] == "1" for f in (a, b))
        # TS103190-2:v1.3.1:6.2.3.4、6.2.4.4 及 TS103190-1:v1.4.1:4.2.6.7。
        # 前三位依次为活动掩码开关、SIMPLE、立体声处理开关。两个长块 sf_info 各 7 位，
        # 随后是 Ls 的 sf_data，终点由 ICLForge 的首个 b_snf_data_exists 给出。
        new_core = (a.core[:3] + b.core[3:10] + a.core[10:17] + b.core[17:finer[k][1]] +
                    a.core[original[k][1]:])
        body = replace(a, core=new_core).unpadded(a.dry)
        budget = len(raw[k])
        assert len(body) <= budget
        packets[k] = body.ljust(budget, b"\0")
        assert iso.count(raw[k]) == 1
        iso = iso.replace(raw[k], packets[k], 1)
        fills[k] = dict(budget=budget, original=a.fill, after_swap=budget - len(body))
    folder = tmp / "ls-control"
    folder.mkdir()
    path = folder / "scene.ac4"
    path.write_bytes(b"".join(map(FILL.sync, packets)))
    path.with_suffix(".mp4").write_bytes(iso)
    control, fields, _ = read_track(Case("noise5", "simple", False, 128, 23), folder, seek)
    assert control == packets
    assert [k for k, (a, b) in enumerate(zip(raw, packets, strict=True)) if a != b] == [3, 4]
    for k, (_, _, codes) in decoded_lines(reader, packets).items():
        assert np.array_equal(codes, finer[k][2])
        a, f = base[k], fields[k]
        assert (a.core_oamd, a.dry, a.upmix, a.metadata, a.presentation, a.factors[1:]) == (
            f.core_oamd, f.dry, f.upmix, f.metadata, f.presentation, f.factors[1:])
    return path, fills


def band_track(path, reader, tmp, pcm, window, band, indices, originals, reference):
    stream = path.read_bytes()
    frames = FILL.raw_packets(stream)
    drp = render(path, tmp, "core", (len(frames) + 2) * FRAME)[3392:3392 + len(pcm)]
    y = drp[:, 4] / 32768
    FILL.iclforge(frames, tmp, 5)
    obj = np.fromfile(tmp / "icl.ess", dtype="<f4").reshape(-1, 5, FRAME)
    essence = obj[:, 3].reshape(-1)[3361:3361 + len(pcm)].astype(float)
    blocks = {}
    for k, (sfactor, _, codes) in decoded_lines(reader, frames).items():
        actual = codes[indices]
        assert np.array_equal(quantize(originals[k], sfactor), actual), (path, k)
        threshold = 0.5 * 2**((sfactor - 100) / 4)
        blocks[k] = dict(sf=sfactor, nonzero=int(np.count_nonzero(actual)),
                         max_input_over_zero_threshold=round(float(np.abs(originals[k]).max() / threshold), 6))

    def error(output):
        return round(float(10 * np.log10(band_power(output[window])[band] / reference[band])), 6)

    band_snr = 10 * np.log10(reference[band] / band_power(y[window] - pcm[window])[band])
    return dict(
        drp_core_energy_error_db=error(y), icl_object_energy_error_db=error(essence),
        drp_core_band_snr_db=round(float(band_snr), 6), overlap_blocks=blocks,
        ac41_sha256=sha(stream), mp4_sha256=sha(path.with_suffix(".mp4").read_bytes()),
        drp_program_sha256=sha(drp.astype("<i2", copy=False).tobytes()),
        drp_other_channels_sha256=sha(drp[:, [0, 1, 2, 3, 5]].astype("<i2", copy=False).tobytes()),
        icl_other_objects_sha256=sha(obj[:, [0, 1, 2, 4]].tobytes()),
    )


def measure(inputs, work, seek, forge_build, encoder):
    check_inputs(inputs)
    FILL.FORGE = forge_build / "forge-probe"
    pcm, fs = sf.read(inputs / "noise5/pink-3.wav")
    assert fs == 48000 and len(pcm) == 196608
    band, = np.flatnonzero(np.isclose(CENTERS, 3981.071706))
    center = CENTERS[band]
    frequencies = (np.arange(FRAME) + 0.5) * fs / (2 * FRAME)
    indices = np.flatnonzero((frequencies >= center * 10**-0.05) & (frequencies < center * 10**0.05))
    originals = input_spectra(pcm, indices)
    w = slice(3 * FRAME, 4 * FRAME)
    reference = band_power(pcm[w])
    gate_db = 10 * np.log10(reference[band] / reference.sum())
    assert gate_db >= -30
    result = {}
    with TemporaryDirectory(dir=work) as temp:
        tmp = Path(temp)
        reader = tmp / "spectrum"
        build_reader(forge_build, reader)
        paths = {f"{rate}-{policy}": work / f"noise5-simple-{rate}-b23" / policy / "scene.ac4"
                 for rate in (128, 256, 768, 1500) for policy in ("uniform", "refined")}
        auto = tmp / "auto"
        auto.mkdir()
        summary = subprocess.check_output([encoder, "--dynamic-core", "--cbr", "128", "--bands", "auto",
                                           inputs / "noise5/scene.txt", auto, "160"], text=True)
        assert "dry parameter bands 7 (automatic, accepted tier)" in summary
        expected = json.loads((M7 / "structure.json").read_text())["tracks"]["noise5-simple-128-b7"]["hashes"]
        for ext, digest in expected.items():
            assert sha((auto / ("scene" + ext)).read_bytes()) == digest
        paths["128-auto-7"] = auto / "scene.ac4"
        paths["128-ls-from-256"], fills = swap_left_surround(work, reader, seek, tmp)
        for name, path in paths.items():
            result[name] = band_track(path, reader, tmp, pcm, w, band, indices, originals, reference)
        edited = render(paths["128-ls-from-256"].with_suffix(".mp4"), tmp, "core", len(pcm))
        assert sha(edited.astype("<i2", copy=False).tobytes()) == result["128-ls-from-256"]["drp_program_sha256"]
    for key in ("drp_other_channels_sha256", "icl_other_objects_sha256"):
        assert result["128-ls-from-256"][key] == result["128-uniform"][key]
    registered = json.loads((HERE.parent / "m6-acceptance-863bd0f/quality.json").read_text())
    old, = (r for r in registered["tracks"] if r["mode"] == "simple" and r["target_bps"] == 128000)
    assert abs(result["128-uniform"]["drp_core_energy_error_db"] - old["channels"]["Ls"]["frame_band_error_range_db"][0]) < 1e-5
    return dict(input_window=[w.start, w.stop], center_hz=float(center), reference_band_db=round(float(gate_db), 6),
                mdct_lines_inclusive=[int(indices[0]), int(indices[-1])], swap_fill_bytes=fills, tracks=result)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for arg in ("inputs", "work", "seek", "forge_build", "encoder"):
        parser.add_argument(arg, type=Path)
    args = parser.parse_args()
    work = args.work.resolve()
    result = measure(args.inputs.resolve(), work, args.seek.resolve(), args.forge_build.resolve(), args.encoder.resolve())
    save(work / "band.json", result)
