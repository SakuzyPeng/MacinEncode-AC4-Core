"""逐对象对照 M2，检查 7/15 对象的标记频带、换行、衰减负例及静态五路 ASF。"""
import argparse
import json
from pathlib import Path
import re
import subprocess
from tempfile import TemporaryDirectory

import numpy as np
import soundfile as sf

from wire import FILL, HERE, band_map, dense_bits, forge, packed, parse, render, save, sync_file, track
from check_ajoc_dry_quantization import REGULARIZATION, marker_reference
from check_m2_short_timing import executable
from check_m3_levels import CENTRE, RATE, db, encode, markers

WINDOW = (16384, 32768)


def mediainfo(path, count):
    log = subprocess.check_output(["mediainfo", "--Details=1", "--ParseSpeed=1.0", path], text=True)
    fields = {}
    for key, want in (("b_ajoc", "Yes"), ("b_static_dmx", "Yes"), ("b_presentation_core_differs", "Yes"),
                      ("b_presentation_core_channel_coded", "Yes"), ("dsi_presentation_channel_mode_core", "0"),
                      ("n_umx_objects_minus1", str(count - 1)), ("n_fullband_upmix_signals_minus1", str(count - 1))):
        assert set(re.findall(rf"\b{key}:\s+(\w+)", log)) == {want}, key
        fields[key] = want
    return fields


def check_markers(count, tmp, examples, trace, probe, drp):
    old = json.loads((HERE.parent / "m3-levels-56aff5b.json").read_text())["iclforge_separate_markers"]
    freq = old[str(count)]["frequencies_hz"]
    bands = band_map()[(np.array(freq) // 375).astype(int)]
    want, predicted = marker_reference([0, 0, 1, 0, 0], 1, REGULARIZATION)
    sources = [(CENTRE, 0, hz, 768, "sin") for hz in freq]
    scene, hashes, warning = encode(tmp, examples / "m3_encode", "markers", RATE, sources)
    baseline = json.loads((HERE.parent / "m3-dry-recovery-6abf4fc.json").read_text())
    assert not warning and hashes == baseline["historical_controls"]["iclforge_separate_markers"][f"markers{count}"]["sha256"]
    raw, frames, _ = track(trace, scene)
    fields = mediainfo(scene.with_suffix(".mp4"), count)
    ref_levels = []
    summed = np.zeros((WINDOW[1] - WINDOW[0], 6))
    for i, hz in enumerate(freq):
        ref = tmp / f"m2-{i}.txt"
        ref.write_text(f"object markers-{i}.wav\nposition 0 1 0\ngain 0\n")
        subprocess.run([examples / "m2_encode", ref, tmp, "160"], capture_output=True, check=True)
        m2 = ref.with_suffix(".ac4")
        samples = forge(probe, tmp, FILL.raw_packets(m2.read_bytes()), 1)[0].astype(float) * 32768
        ref_levels.append(markers(samples, *WINDOW, [hz])[0, 0])
        summed += render(drp, m2)[slice(*WINDOW)]
    full = render(drp, scene.with_suffix(".ac4"))[slice(*WINDOW)].astype(float)
    mix_freq = markers(full, 0, len(full), freq)[:, 2]
    ref_freq = markers(summed, 0, len(summed), freq)[:, 2]
    controls = {}
    for mode in ("original", "swap-0-1", "attenuate-last"):
        if mode == "original":
            packets, decoded, digest = raw, frames, hashes[".ac4"]
        else:
            packets = []
            for f in frames:
                q = f.indices.copy()
                if mode == "swap-0-1":
                    q[[0, 1]] = q[[1, 0]]
                elif q[-1, 2, bands[-1]] == 60:
                    q[-1, 2, bands[-1]] = 55
                packets.append(f.assemble(dry=dense_bits(q)))
            path = tmp / (mode + ".ac4")
            digest = sync_file(path, packets)
            decoded = parse(trace, packets)
            for f, changed in zip(frames, decoded, strict=True):
                assert (f.core, f.after_dry, f.metadata, f.presentation, f.prefix) == (
                    changed.core, changed.after_dry, changed.metadata, changed.presentation, changed.prefix)
        pcm = forge(probe, tmp, packets, count)[0].astype(float) * 32768
        # 行为输出对象，列为事先固定的标记频率。
        amplitudes = markers(pcm, *WINDOW, freq).T
        relative = db(amplitudes, np.array(ref_levels)[:, None])
        own = np.diag(relative).copy()
        np.fill_diagonal(relative, -np.inf)
        other = np.max(relative, axis=1)
        indices_failed = [i for i, band in enumerate(bands) if any(
            f.indices[i, :, band].tolist() != want for f in decoded[5:16])]
        level_failed = np.flatnonzero(abs(own - predicted) > 0.10).tolist()
        identity_failed = np.flatnonzero(other > -60).tolist()
        expected = {"original": [], "swap-0-1": [0, 1], "attenuate-last": [count - 1]}[mode]
        assert indices_failed == level_failed == expected
        assert identity_failed == ([0, 1] if mode == "swap-0-1" else [])
        controls[mode] = dict(ac41_sha256=digest, index_failures=indices_failed, level_failures=level_failed,
                              leakage_failures=identity_failed, own_vs_m2_db=own.round(5).tolist(),
                              worst_other_vs_m2_db=round(float(max(other)), 5))
    return dict(frames=len(frames), hashes=hashes, mediainfo=fields, marker_bands=bands.tolist(),
                expected_row=want, predicted_vs_m2_db=round(predicted, 6), controls=controls,
                drp_vs_sum_m2_max_marker_db=round(float(max(abs(db(mix_freq, ref_freq)))), 5),
                drp_vs_sum_m2_rms_by_channel_pcm16=np.sqrt(np.mean((full - summed)**2, axis=0)).round(5).tolist())


def core_and_silence(tmp, baseline, examples, trace, probe, drp):
    _, frames, _ = track(trace, baseline / "anchors.ac4")
    # 核心语法顺序 L、R、Ls、Rs、C。五个锚点都在 0 dB，实际下混等于五份源 WAV。
    for i, source in enumerate((0, 1, 3, 4, 2)):
        wav = baseline / f"anchors-{source}.wav"
        subprocess.run([examples / "m1_encode", wav, tmp, "--adaptive", "160"], check=True, capture_output=True)
        mono = FILL.raw_packets((tmp / wav.with_suffix(".ac4").name).read_bytes())
        for k, (f, m1) in enumerate(zip(frames, mono, strict=True)):
            body = packed("00" + f.asf[i])  # mono_codec_mode=SIMPLE、spec_frontend=ASF
            # ADR-0003 单声道布局，见 M1 复核 interop.py。用两项长度重建 TOC（含扩展长度）。
            prefix = "".join(f"{v:08b}" for v in m1[:9])[:68]
            assert prefix[:12] == f"10{k:010b}" and (prefix[55:57], prefix[65:67]) == ("01", "00")
            audio = (len(body) << 1).to_bytes(2, "big") + body + f.metadata
            pres = bytes.fromhex("7c0400")
            assert m1 == FILL.make_toc(prefix, [len(audio), len(pres)]) + audio + pres
    outcomes = {}
    for name in ("silence", "cancel"):
        wavs = [np.zeros(RATE, dtype=np.int16)]
        if name == "cancel":
            tone, _ = sf.read(baseline / "anchors-0.wav", dtype="int16")
            wavs = [tone, -tone]
        lines = []
        for i, samples in enumerate(wavs):
            wav = tmp / f"{name}-{i}.wav"
            sf.write(wav, samples, RATE, subtype="PCM_16")
            lines.extend([f"object {wav.name}", "position 0 1 0"])
        scene = tmp / f"{name}.txt"
        scene.write_text("\n".join(lines) + "\n")
        subprocess.run([examples / "m3_encode", scene, tmp], check=True, capture_output=True)
        packets, parsed, _ = track(trace, scene)
        assert all((f.indices == 50).all() for f in parsed)
        assert not np.any(render(drp, scene.with_suffix(".ac4")))
        ess, mix, _, _ = forge(probe, tmp, packets, len(wavs))
        assert not np.any(ess) and not np.any(mix)
        outcomes[name] = dict(frames=len(parsed), zero_indices=len(parsed) * len(wavs) * 5 * 23)
    return dict(anchor_channel_frames=len(frames) * 5, silence=outcomes)


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("work", type=Path)
    p.add_argument("examples", type=Path)
    for tool in ("trace", "forge"):
        p.add_argument(tool, type=executable)
    p.add_argument("--drp", type=executable, default="drp")
    a = p.parse_args()
    result = {}
    for n in (7, 15):
        with TemporaryDirectory(dir=a.work) as tmp:
            result[str(n)] = check_markers(n, Path(tmp).resolve(), a.examples.resolve(), a.trace, a.forge, a.drp)
    with TemporaryDirectory(dir=a.work) as tmp:
        result["core"] = core_and_silence(Path(tmp).resolve(), a.work.resolve() / "baseline",
                                          a.examples.resolve(), a.trace, a.forge, a.drp)
    save(a.work / "identity.json", result)
