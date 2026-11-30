"""五锚点起止和不同声道电平的等预算对照。复用 M6 的独立分帧、ICLForge 读回与 DRP 渲染。"""

import argparse
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
from tempfile import TemporaryDirectory

import numpy as np
import soundfile as sf

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
BASE = HERE.parent / "m6-acceptance-863bd0f"
sys.path.insert(0, str(BASE))
from audio import FRAME, SPEAKERS, render
from replay import Case, MODES, PROBE, REGRESSION, load_module, save, sha
from structure import FILL, check_dsi, demux, sample_table, seek_fields, split_frame

COMMIT = "44a1569ec4d7a842985981da6bcabd0b881253be"
DELAY = 3392
M5 = load_module("m5_replay", REGRESSION / "replay.py")


def build_encoders(out):
    metadata = subprocess.check_output(["cargo", "metadata", "--locked", "--no-deps", "--format-version", "1"], cwd=ROOT)
    target = Path(json.loads(metadata)["target_directory"])
    tables = Path(os.environ.get("MACINENCODE_SPEC_TABLES", target / "spec-tables")).resolve()
    env = dict(os.environ, MACINENCODE_SPEC_TABLES=str(tables))
    build = subprocess.check_output(["cargo", "build", "--locked", "--release", "-p", "libm", "--message-format=json"],
                                    cwd=ROOT, text=True)
    libm, = (Path(file) for line in build.splitlines() for file in json.loads(line).get("filenames", [])
             if file.endswith(".rlib"))
    out.mkdir()
    with TemporaryDirectory() as tmp:
        source = Path(tmp)
        archive = subprocess.check_output(["git", "archive", COMMIT, "crates", "spec/MANIFEST.json"], cwd=ROOT)
        subprocess.run(["tar", "-xf", "-"], input=archive, cwd=source, check=True)
        crate = source / "crates/macinencode-ac4-core"
        library = source / "libmacinencode_ac4_core.rlib"
        rustc = ["rustc", "--edition=2024", "-O"]
        for name in ("m6_uniform", "m6_split"):
            if name == "m6_split":
                subprocess.run(["git", "apply", HERE / "allocation.patch"], cwd=source, check=True,
                               env=dict(env, GIT_CEILING_DIRECTORIES=str(source.parent)))
            subprocess.run([*rustc, "--crate-type=rlib", "--crate-name=macinencode_ac4_core",
                            "--cfg", 'feature="spec-tables"', "--cfg", 'feature="ajoc-tables"',
                            "--extern", f"libm={libm}", crate / "src/lib.rs", "-o", library], cwd=ROOT, env=env, check=True)
            subprocess.run([*rustc, "-L", f"dependency={libm.parent}", "--extern", f"macinencode_ac4_core={library}",
                            crate / "examples/m3_encode.rs", "-o", out / name], cwd=ROOT, env=env, check=True)
    return out


def inputs(previous, out):
    M5.check_inputs(previous / "scenes")
    scene = previous / "scenes/anchors.txt"

    def read(path):
        values, rate = sf.read(path, dtype="float32")
        assert rate == 48000 and values.ndim == 1
        return values

    def write(name, samples):
        directory = out / "inputs" / name
        directory.mkdir(parents=True)
        for i, values in enumerate(samples.T):
            M5.wave_file(directory / f"anchor-{i}.wav", values.astype("<f4"), 3)
        path = directory / "anchors.txt"
        shutil.copyfile(scene, path)
        return path, samples.astype("float64")

    tones = np.column_stack([read(scene.parent / f"anchor-{i}.wav") for i in range(5)])
    assert tones.shape == (48000, 5)
    scenes = dict(anchors=(scene, tones.astype("float64")),
                  guarded=write("guarded", np.pad(tones, ((4096, 4096), (0, 0)))))
    pink_dir = previous / "noise"
    registered = json.loads((PROBE / "results.json").read_text())["inputs"]
    assert sha((pink_dir / "pink-1.wav").read_bytes()) == registered["pink-1.wav"]
    bank = [read(pink_dir / f"pink-{i}.wav") for i in range(5)]
    for i, wave in enumerate(bank):
        assert np.array_equal(np.roll(bank[0], -i * 13107), wave)
    pink = np.column_stack(bank)[:16 * FRAME]
    divisors = [1, 2, 4, 16, 64]
    for name, scale in (("equal", [1] * 5), ("descending", divisors), ("ascending", divisors[::-1])):
        scenes[name] = write(name, pink / np.asarray(scale, dtype="float32"))
    return scenes


@dataclass
class Track:
    pcm: np.ndarray
    factors: np.ndarray
    sizes: list
    fills: list
    hashes: tuple


def encode(examples, seek, scene, samples, mode, kbps, priority, out):
    out.mkdir(parents=True)
    program = "m6_uniform" if priority == "uniform" else "m6_split"
    cmd = [examples / program, MODES[mode]]
    if kbps:
        cmd += ["--cbr", str(kbps)]
    result = subprocess.run([*cmd, scene, out, "160"], capture_output=True, text=True,
                            env=dict(os.environ, M6_PROBE_PRIORITY=priority))
    if result.returncode:
        raise RuntimeError(f"{out.name}: {result.stderr}")
    path = out / "anchors.mp4"
    sync = path.with_suffix(".ac4")
    data, stream = path.read_bytes(), sync.read_bytes()
    frames = FILL.raw_packets(stream)
    assert len(frames) == (samples + DELAY + FRAME - 1) // FRAME and frames == demux(path, data)
    config, entries = sample_table(data, len(frames))
    if kbps:
        check_dsi(config, kbps * 1000, 5)
    fills = []
    for k, raw in enumerate(frames):
        _, _, fill, entry = split_frame(raw, k, bool(kbps))
        assert entry == (k in entries)
        if kbps:
            assert len(raw) == (k + 1) * 2000 * kbps // 375 - k * 2000 * kbps // 375
        fills.append(fill)
    case = Case("anchors", mode, kbps * 1000, 5, samples, "probe")
    _, factors = seek_fields(seek, frames, entries, case)
    # 动态核心的写入顺序为 Ls、Rs、L、R、C。DRP 的 5.1 中第 3 列（从 0 起）为 LFE。
    factors = np.asarray(factors)[:, [2, 3, 4, 0, 1]]
    edited = render(path, out, "core", samples)
    raw_pcm = render(sync, out, "core", (len(frames) + 2) * FRAME)
    assert np.array_equal(edited, raw_pcm[DELAY:DELAY + samples])
    pcm = edited[:, [col for _, col in SPEAKERS]].astype("float64") / 32768
    return Track(pcm, factors, list(map(len, frames)), fills, (sha(stream), sha(data)))


def db(signal, error):
    return round(float(10 * np.log10(signal / error)), 4) if error else "+inf"


def channel_snr(x, y):
    return [db(s, e) for s, e in zip((x**2).sum(axis=0), ((y - x)**2).sum(axis=0), strict=True)]


def passband_energy(pcm):
    blocks = pcm.reshape(-1, FRAME, pcm.shape[1])
    frequencies = np.fft.rfftfreq(FRAME, 1 / 48000)
    power = abs(np.fft.rfft(blocks, axis=1)[:, frequencies < 18000, :])**2
    return power[:, 0].sum(axis=0) + 2 * power[:, 1:].sum(axis=(0, 1))


def onsets(examples, seek, scenes, out, key):
    name, mode = key
    scene, x = scenes[name]
    begin = 4096 if name == "guarded" else 0
    end = begin + 48000
    windows = dict(first_256=(begin, begin + 256), first_2048=(begin, begin + FRAME),
                   steady=(begin + 8192, begin + 40960), last_2048=(end - FRAME, end), last_256=(end - 256, end))
    rows = []
    uniform_factors = {}
    variants = [(r, "uniform") for r in (0, 128, 256, 768)] + [(r, "fill") for r in (128, 256)]
    for kbps, policy in variants:
        track = encode(examples, seek, scene, len(x), mode, kbps, policy, out / f"{name}-{mode}-{kbps}-{policy}")
        if kbps == 0:
            fixed = track
        offsets = track.factors - fixed.factors
        assert np.all(offsets >= 0)
        if policy == "uniform":
            assert np.all(offsets == offsets[:, :1])
            uniform_factors[kbps] = track.factors
        else:
            assert np.isin(track.factors - uniform_factors[kbps], [-1, 0]).all()
        changed = [dict(k=k, offsets=row.tolist(), fixed_raw=fixed.sizes[k], raw=track.sizes[k], fill=track.fills[k])
                   for k, row in enumerate(offsets) if row.any()]
        if name == "anchors" and kbps == 768:
            rows_m6 = json.loads((BASE / "structure.json").read_text())
            old, = (r for r in rows_m6 if (r["scene"], r["mode"], r["target_bps"]) == (name, mode, 768000))
            assert track.hashes == (old["ac41_sha256"], old["mp4_sha256"])
        a, b = windows["steady"]
        row = dict(kbps=kbps or "fixed", policy=policy, ac41_sha256=track.hashes[0], changed_frames=changed,
                   pcm_equals_fixed=bool(np.array_equal(track.pcm, fixed.pcm)),
                   steady_pcm_equals_fixed=bool(np.array_equal(track.pcm[a:b], fixed.pcm[a:b])),
                   snr_db={w: channel_snr(x[i:j], track.pcm[i:j]) for w, (i, j) in windows.items()})
        if begin:
            for w, silence in (("before", track.pcm[begin - FRAME:begin]), ("after", track.pcm[end:end + FRAME])):
                row[w + "_peak_pcm16"] = np.rint(32768 * abs(silence).max(axis=0)).astype(int).tolist()
        rows.append(row)
    return dict(scene=name, mode=mode, tracks=rows)


def allocation(examples, seek, scenes, out, key):
    name, mode, kbps = key
    path, x = scenes[name]
    low_reference = passband_energy(x)
    rows = {}
    for policy in ("uniform", "strong", "weak", "fill"):
        track = encode(examples, seek, path, len(x), mode, kbps, policy, out / f"{name}-{mode}-{kbps}-{policy}")
        if policy == "uniform":
            uniform = track
        assert track.sizes == uniform.sizes
        if name == "equal" and policy in ("strong", "weak"):
            assert track.hashes == uniform.hashes
        y = track.pcm
        diff = track.factors - uniform.factors
        if policy == "fill":
            assert np.isin(diff, [-1, 0]).all()
        low_errors = passband_energy(y - x)
        rows[policy] = dict(ac41_sha256=track.hashes[0], channel_snr_db=channel_snr(x, y),
                            pooled_snr_db=db((x**2).sum(), ((y - x)**2).sum()),
                            below_18khz_channel_snr_db=[db(s, e) for s, e in zip(low_reference, low_errors, strict=True)],
                            nonuniform_frames=int(np.count_nonzero(np.ptp(diff, axis=1))),
                            max_distinct_offsets=max(len(set(frame)) for frame in diff),
                            total_fill_bytes=sum(track.fills))
    return dict(scene=name, mode=mode, kbps=kbps, frames=len(uniform.sizes), policies=rows)


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("acceptance_work", type=Path)
    p.add_argument("seek_driver", type=Path)
    p.add_argument("out", type=Path, help="新建的实验目录")
    p.add_argument("--jobs", default=2, type=int)
    args = p.parse_args()
    out = args.out.resolve()
    out.mkdir(parents=True, exist_ok=False)
    examples = build_encoders(out / "bin")
    scenes = inputs(args.acceptance_work.resolve(), out)
    shared = examples, args.seek_driver.resolve(), scenes, out
    with ThreadPoolExecutor(args.jobs) as pool:
        tones = [(s, m) for s in ("anchors", "guarded") for m in MODES]
        levels = [(s, m, r) for s in ("equal", "descending", "ascending") for m in MODES for r in (128, 256, 768)]
        save(out / "onsets.json", list(pool.map(lambda k: onsets(*shared, k), tones)))
        save(out / "allocation.json", list(pool.map(lambda k: allocation(*shared, k), levels)))
