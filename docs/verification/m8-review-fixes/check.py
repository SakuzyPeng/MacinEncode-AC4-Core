"""用有声输入核对 ADR-0015 的静音对象路由及 ADR-0018 的 DRP presentation 选择。"""

import argparse
import json
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory

import numpy as np
import soundfile as sf

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "m6-acceptance-863bd0f"))
from audio import FILL, render
from replay import sha
from check_m2_short_timing import decode

FRAME = 2048
SAMPLES = 17 * FRAME
RATE = 48000
ANCHORS = ["-1 1 0", "1 1 0", "0 1 0", "-1 0 0", "1 0 0"]


def obj(name, position, gain=0):
    return f"object {name}.wav\nposition {position}\ngain {gain}\n"


def encode(encoder, work, name, scene, options):
    scene_path = work / f"{name}.txt"
    scene_path.write_text(scene, encoding="utf-8")
    out = work / name
    out.mkdir()
    result = subprocess.run([encoder, "--dynamic-core", "--sparse", *options, scene_path, out, "160"],
                            check=True, capture_output=True, text=True, timeout=120)
    return out / f"{name}.ac4", result.stderr


def object_pcm(stream, objects):
    packets = FILL.raw_packets(stream.read_bytes())
    FILL.iclforge(packets, stream.parent, objects)
    pcm = np.fromfile(stream.parent / "icl.ess", dtype="<f4")
    pcm = pcm.reshape(len(packets), objects, FRAME).transpose(1, 0, 2).reshape(objects, -1)
    if not np.isfinite(pcm).all():
        raise ValueError(f"{stream.name}: non-finite object PCM")
    return pcm


def muted_pair(encoder, work):
    rng = np.random.default_rng(63)
    scene = ""
    for name in ["left-source", "right-source"]:
        sf.write(work / f"{name}.wav", rng.uniform(-0.022, 0.022, SAMPLES), RATE, subtype="PCM_16")
        scene += obj(name, ANCHORS[2])
    sf.write(work / "zero.wav", np.zeros(SAMPLES), RATE, subtype="PCM_16")
    sf.write(work / "noise.wav", rng.uniform(-0.45, 0.45, SAMPLES), RATE, subtype="PCM_16")
    outputs = {}
    for name, third, wet in [("dry", "zero", False), ("wet-zero", "zero", True), ("wet-noise", "noise", True)]:
        stream, _ = encode(encoder, work, name, scene + obj(third, ANCHORS[4], "-inf"),
                           ["--bands", "7"] + (["--decorrelators", "1"] if wet else []))
        outputs[name] = object_pcm(stream, 3)[:2]
    if not np.array_equal(outputs["wet-zero"], outputs["wet-noise"]):
        raise ValueError("muted source changed the other two decoded objects")
    correlations = {key: float(np.corrcoef(pcm[:, 8000:30000])[0, 1]) for key, pcm in outputs.items()}
    if not (correlations["dry"] > 0.9 and abs(correlations["wet-zero"]) < 0.1):
        raise ValueError(f"unexpected shared-pair correlations: {correlations}")
    return dict(correlations=correlations, audible_pair_f32le_sha256=sha(outputs["wet-noise"].tobytes()))


def drp_nonzero(media, mode, source_samples):
    if mode == "default":
        wav = media.parent / "default.wav"
        pcm = decode("drp", media, wav, mode)
        wav.unlink()
    else:
        pcm = render(media, media.parent, mode, source_samples)
    if pcm.shape != (source_samples, 6):
        raise ValueError((media.name, mode, pcm.shape))
    return int(np.count_nonzero(pcm))


def compatibility(encoder, work):
    t = np.arange(SAMPLES) / RATE
    tracks = []
    for i in range(20):
        name = f"tone-{i}"
        sf.write(work / f"{name}.wav", 0.014 * np.sin(2 * np.pi * (375 + 187.5 * i) * t),
                 RATE, subtype="PCM_16")
        tracks.append(obj(name, ANCHORS[i % len(ANCHORS)]))
    rows = []
    for n in [17, 18, 19, 20]:
        reference = None
        for level in ([None] if n == 17 else [None, 4]):
            written = (3 if n == 17 else 7) if level is None else level
            stream, stderr = encode(encoder, work, f"n{n}-level{written}", "".join(tracks[:n]),
                                    [] if level is None else ["--md-compat", str(level)])
            warning = f"warning: md_compat {written}" in stderr
            if warning != (n >= 18):
                raise ValueError((stream.name, stderr))
            pcm = object_pcm(stream, n)
            if not np.any(pcm[:, 8000:30000] != 0.0, axis=1).all():
                raise ValueError(f"{stream.name}: silent ICLForge object")
            digest = sha(pcm.tobytes())
            if reference is not None and reference != digest:
                raise ValueError(f"{stream.name}: md_compat changed ICLForge object PCM")
            reference = digest
            measured = {}
            for media in [stream, stream.with_suffix(".mp4")]:
                length = pcm.shape[1] + 2 * FRAME if media == stream else SAMPLES
                counts = {mode: drp_nonzero(media, mode, length) for mode in ["default", "core", "objects"]}
                if written in (3, 4) and not (counts["core"] and counts["objects"]):
                    raise ValueError((media.name, "inaudible DRP positive control", counts))
                measured[media.suffix[1:]] = counts
            rows.append(dict(objects=n, md_compat=written, iclforge_objects_f32le_sha256=digest,
                             drp_nonzero_pcm16_values=measured))
    return rows


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for arg in ["encoder", "forge_probe", "work"]:
        parser.add_argument(arg, type=Path)
    args = parser.parse_args()
    encoder = args.encoder.resolve()
    FILL.FORGE = args.forge_probe.resolve()
    args.work.mkdir(parents=True, exist_ok=True)
    with TemporaryDirectory(dir=args.work.resolve()) as tmp:
        work = Path(tmp)
        report = dict(drp=subprocess.check_output(["drp", "--version"], text=True).strip(),
                      encoder_sha256=sha(encoder.read_bytes()), forge_probe_sha256=sha(FILL.FORGE.read_bytes()),
                      muted_pair=muted_pair(encoder, work), presentations=compatibility(encoder, work))
    print(json.dumps(report, indent=2, allow_nan=False))


if __name__ == "__main__":
    main()
