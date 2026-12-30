#!/usr/bin/env python3
"""用 ICLForge 的单对象 PCM、DRP 和独立 QMF 核对 A-SPX 的包络与噪声底。"""

import argparse
import hashlib
import io
import json
import struct
import subprocess
import zipfile
from pathlib import Path
from tempfile import TemporaryDirectory

import numpy as np
import soundfile as sf

from check_object_short_timing import DELAY, HOP, executable
from check_ajoc_levels import RATE, render
from gen_spec_tables import (
    ASPX_CODEBOOKS, C_FILE, PART1_ATTACHMENT, load_documents, parse_c_arrays,
    parse_c_float_array, verified_bytes,
)

ROOT = Path(__file__).resolve().parents[1]
TARGET_BAND = (22125, 23250)
SOURCE_BAND = (13875, 15000)
STEP_DB = 10 * np.log10(2) / 2
SAMPLES = 32 * HOP
FORGE_DELAY = 3361


def reference_tables():
    spec = ROOT / "spec"
    attachment = verified_bytes(spec, load_documents(spec), PART1_ATTACHMENT)
    with zipfile.ZipFile(io.BytesIO(attachment)) as archive:
        source = archive.read(C_FILE).decode("ascii")
    names = {f"{book}_{part}" for book in ASPX_CODEBOOKS for part in ("LEN", "CW")}
    arrays = parse_c_arrays(source, names)
    books = []
    for book in ASPX_CODEBOOKS:
        books.append([format(word, f"0{width}b") for word, width in
                      zip(arrays[book + "_CW"], arrays[book + "_LEN"], strict=True)])
    return np.array(parse_c_float_array(source, "QWIN", 640)), books


def band_noise(rng, low, high):
    freq = np.fft.rfftfreq(HOP, 1 / RATE)
    mask = (low <= freq) & (freq < high)
    bins = np.zeros(freq.shape, dtype=complex)
    bins[mask] = np.exp(2j * np.pi * rng.random(mask.sum()))
    period = np.fft.irfft(bins, n=HOP)
    return np.tile(period / np.sqrt(np.mean(period**2)), SAMPLES // HOP)


def target_energy(samples, qwin, frame):
    # 直接按伪代码 65 折叠及调制，取 32 个时隙、三个目标子带的平均功率。
    modulation = np.exp(1j * np.pi / 128 * np.outer(np.arange(59, 62) + 0.5, 2 * np.arange(128) - 1))
    power = []
    for slot in range(32):
        end = frame * HOP - 736 + (slot + 1) * 64
        pcm = samples[end - 640:end][::-1].astype(float) * 32768
        folded = (pcm * qwin).reshape(5, 128).sum(axis=0)
        power.extend(np.abs(modulation @ folded)**2)
    return float(np.mean(power))


def raw_frames(sync):
    frames = []
    pos = 0
    while pos < len(sync):
        if sync[pos:pos + 2] != b"\xac\x41":
            raise ValueError("AC41 同步字不符")
        size = int.from_bytes(sync[pos + 2:pos + 4], "big")
        if not 0 < size <= 16384 or pos + size + 6 > len(sync):
            raise ValueError("同步帧长度异常")
        frames.append(sync[pos + 4:pos + 4 + size])
        pos += size + 6
    return frames


def centre_levels(raw, books):
    # 此探针只有 C 发声。用两个静音双声道元素定位三个连续元素的边界。
    signal, noise = books
    offset = "111" if raw[2] & 0x20 else ""
    pair = offset + "0" * 17 + signal[0] * 2 + noise[29] * 2
    prefix = pair * 2 + offset + "0" * 9
    bits = "".join(format(byte, "08b") for byte in raw)
    if bits.count(prefix) != 1:
        raise ValueError("三个 A-SPX 元素的交叉偏移或 FIXFIX 边界不符")
    tail = bits.split(prefix)[1]
    q, = [i for i, code in enumerate(signal) if tail.startswith(code)]
    tail = tail[len(signal[q]):]
    n, = [i for i, code in enumerate(noise) if tail.startswith(code)]
    if not tail[len(noise[n]):].startswith("1"):  # b_dmx_timing
        raise ValueError("中置噪声码字后未读到核心 OAMD 定时")
    return q, n


def encode(encoder, directory, name, samples, events=""):
    wav = directory / (name + ".wav")
    sf.write(wav, samples, RATE, subtype="FLOAT")
    scene = wav.with_suffix(".txt")
    scene.write_text(f"object {wav.name}\nposition 0 1 0\ngain 0\n" + events, encoding="utf-8")
    subprocess.run([encoder, "ajoc", "--aspx", scene, directory], check=True, capture_output=True)
    return wav.with_suffix(".ac4")


def object_pcm(forge, directory, frames):
    packets = directory / "packets"
    packets.write_bytes(b"".join(struct.pack("<I", len(f)) + f for f in frames))
    run = subprocess.run([forge, packets, directory / "objects", "1"], capture_output=True, text=True)
    if run.returncode:
        raise RuntimeError(f"ICLForge 退出码 {run.returncode}，{run.stderr.strip()}")
    pcm = np.fromfile(directory / "objects.ess", dtype="<f4").astype(float)
    if len(pcm) != len(frames) * HOP or not np.isfinite(pcm).all():
        raise ValueError("ICLForge 的对象 PCM 长度或样本异常")
    return pcm


def band_power(pcm, band):
    freq = np.fft.rfftfreq(len(pcm), 1 / RATE)
    spectrum = np.fft.rfft(pcm * np.hanning(len(pcm)))
    return np.sum(np.abs(spectrum[(band[0] <= freq) & (freq < band[1])])**2)


def band_error(source, decoded, delay, band):
    start, end = 5 * HOP, 21 * HOP
    if len(source) < end or len(decoded) < end + delay:
        raise ValueError("稳态窗口超出采样范围")
    ref = band_power(source[start:end], band)
    actual = band_power(decoded[start + delay:end + delay], band)
    return float(10 * np.log10(actual / ref))


def verify(args, directory):
    qwin, books = reference_tables()
    rng = np.random.default_rng(22059)
    donor = band_noise(rng, 13950, 14940)
    high = band_noise(rng, 22200, 23190)
    tone = np.sin(2 * np.pi * 22687.5 * np.arange(SAMPLES) / RATE)
    report = {"forge_probe_sha256": hashlib.sha256(args.forge.read_bytes()).hexdigest(), "pulses": {}}

    for sample in (23552, 23744):
        pcm = np.zeros(SAMPLES, dtype=np.float32)
        pcm[sample] = 0.5
        media = encode(args.encoder, directory, f"pulse-{sample}", pcm)
        output = object_pcm(args.forge, directory, raw_frames(media.read_bytes()))
        peak = int(np.argmax(np.abs(output)))
        peaks = [int(np.argmax(np.abs(render(args.drp, media.with_suffix(ext))[:, 2].astype(float))))
                 for ext in (".ac4", ".mp4")]
        if peaks != [sample + DELAY, sample] or peak != sample + FORGE_DELAY:
            raise ValueError(f"输入采样 {sample} 的 ICLForge、DRP 峰位异常 {peak}, {peaks}")
        report["pulses"][str(sample)] = {"iclforge": peak, "drp_ac4": peaks[0], "drp_mp4": peaks[1]}

    report["levels"] = {}
    cases = [
        ("two_bands_002", 0.05 * donor + 0.02 * high, (46, 29)),
        ("two_bands_004", 0.05 * donor + 0.04 * high, (50, 29)),
        ("weaker_donor", 0.015 * donor + 0.02 * high, (47, 5)),
        ("high_noise_only", 0.02 * high, (48, 0)),
        ("high_tone_only", 0.02 * tone, (46, 0)),
    ]
    for name, samples, expected in cases:
        pcm = samples.astype(np.float32)
        media = encode(args.encoder, directory, name, pcm)
        sync = media.read_bytes()
        frames = raw_frames(sync)
        indices = centre_levels(frames[10], books)
        energy = target_energy(pcm, qwin, 10)
        output = object_pcm(args.forge, directory, frames)
        error = band_error(pcm, output, FORGE_DELAY, TARGET_BAND)
        if indices != expected or not -STEP_DB <= error <= STEP_DB:
            raise ValueError(f"{name} 的信号和噪声索引为 {indices}，带内偏差 {error:.4f} dB")
        entry = {"indices": indices, "target_qmf_energy": energy, "object_band_error_db": error,
                 "ac4_sha256": hashlib.sha256(sync).hexdigest()}
        if name.startswith("two_bands"):
            if indices[0] != int(np.floor(2 * np.log2(energy / 64) + 0.5)):
                raise ValueError("两档稳态包络与独立 QMF 的绝对标度不符")
            for ext, delay in [(".ac4", DELAY), (".mp4", 0)]:
                low = render(args.drp, media.with_suffix(ext))[:, 2].astype(float) / 32768
                low_db = band_error(pcm, low, delay, SOURCE_BAND)
                if not -0.10 <= low_db <= 0.10:
                    raise ValueError(f"{name}{ext} 的 DRP 复制源频带偏差 {low_db:.4f} dB")
                entry[f"drp_{ext[1:]}_source_band_error_db"] = low_db
        report["levels"][name] = entry

    media = encode(args.encoder, directory, "gain_events", (0.05 * donor + 0.02 * high)[:8 * HOP],
                   "event 2081 0 gain -6\nevent 8193 0 gain 0\n")
    frames = raw_frames(media.read_bytes())
    for raw in frames:
        centre_levels(raw, books)
    entries = [i for i, frame in enumerate(frames) if frame[2] & 0x20]
    dependent = sorted(set(range(len(frames))) - set(entries))
    if len(frames) != 10 or dependent != [2, 5]:
        raise ValueError(f"增益场景的帧数与依赖帧异常 {len(frames)}, {dependent}")
    for i in entries:
        object_pcm(args.forge, directory, frames[i:])
    report["structure"] = {"frames": len(frames), "dependent_zero_based": dependent, "cold_starts": len(entries)}
    # DRP 的 18 kHz 界限到交叉子带之间，由 ICLForge 全带输出核对三个稳态频率。
    frequencies = (18750, 20250, 21750)
    time = np.arange(SAMPLES) / RATE
    pcm = sum(0.03 * np.sin(2 * np.pi * f * time) for f in frequencies).astype(np.float32)
    media = encode(args.encoder, directory, "below_crossover", pcm)
    output = object_pcm(args.forge, directory, raw_frames(media.read_bytes()))
    report["below_crossover_db"] = {}
    for hz in frequencies:
        error = band_error(pcm, output, FORGE_DELAY, (hz - 100, hz + 100))
        if not -0.10 <= error <= 0.10:
            raise ValueError(f"{hz} Hz 标记电平偏差 {error:.4f} dB")
        report["below_crossover_db"][str(hz)] = error
    return report


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--encoder", required=True, type=executable)
    parser.add_argument("--forge", required=True, type=executable, help="直接对象验收所用的单对象 forge-probe")
    parser.add_argument("--drp", type=executable, default="drp")
    args = parser.parse_args()
    with TemporaryDirectory() as tmp:
        report = verify(args, Path(tmp))
    print(json.dumps(report, indent=2, ensure_ascii=False))


if __name__ == "__main__":
    main()
