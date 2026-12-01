"""用 ICLForge 的对象接口及扬声器渲染器核对 LFE 路由。"""

import argparse
import json
from pathlib import Path
import shlex
import subprocess
from tempfile import TemporaryDirectory

import numpy as np

from common import (HERE, HOP, MANIFEST, OBJECT_COUNTS, SILENT_FULLBAND, VERIFICATION,
                    packed, preroll, read_track, save, sha)

LAYOUTS = {"1.0": 1, "2.0": 2, "5.1": 6, "7.1": 8, "7.1.4": 12}
TOOLS = json.loads((VERIFICATION / "m5-acceptance-66e08f5/summary.json").read_text())["independent_tools"]


def build_probe(cache, tmp):
    rules = (cache / "build.ninja").read_text().splitlines()
    compile_cmd = shlex.split(next(line.split(" = ", 1)[1] for line in rules if line.startswith("  command = ")))
    old_main = next(line.split(":")[0].removeprefix("build ") for line in rules if line.endswith("/forge-driver.cpp"))
    link = next(line.split(": link ")[1] for line in rules if line.startswith("build forge-probe:"))
    objects = [cache / obj for obj in link.split() if obj != old_main]
    manifest = "".join(f"{p.name} {sha(p.read_bytes())}\n" for p in objects)
    digest = sha(manifest.encode())
    obj = tmp / "layout.o"
    exe = tmp / "layout"
    subprocess.run([*compile_cmd[:compile_cmd.index("-MMD")], "-c", HERE / "layout_probe.cpp", "-o", obj], check=True)
    subprocess.run([compile_cmd[0], "-mmacosx-version-min=15.0", obj, *objects, "-o", exe], check=True)
    return exe, digest


def decode(probe, layout, frames, objects, lead, samples):
    raw = subprocess.check_output([probe, layout, str(objects)], input=packed(frames), timeout=60)
    channels = 1 + LAYOUTS[layout]
    pcm = np.frombuffer(raw, dtype="<f4").reshape(len(frames), channels, HOP)
    start = 3361 + lead * HOP
    window = pcm.transpose(0, 2, 1).reshape(-1, channels)[start:start + samples]
    assert window.shape == (samples, channels) and np.isfinite(window).all()
    return window


def check_prefixes(probe, source, tmp):
    # M6 forge-probe 输出各个对象的 PCM，以及每项增益和位置更新的采样坐标。
    packet_file, prefix = tmp / "inputs.bin", tmp / "objects"
    tracks = total_objects = 0
    for row in MANIFEST:
        scene = row["scene"]
        if scene not in SILENT_FULLBAND and scene not in OBJECT_COUNTS:
            continue
        _, frames, _ = read_track(source, row)
        count = 1 + OBJECT_COUNTS.get(scene, 1)
        updates = []
        for packets in ([frames[0]], preroll(frames, 4)[:4]):
            packet_file.write_bytes(packed(packets))
            subprocess.run([probe, packet_file, prefix, str(count)], check=True, capture_output=True, timeout=60)
            first = []
            for suffix in (".events", ".positions"):
                lines = prefix.with_suffix(suffix).read_text().splitlines()
                records = [line.split() for line in lines if line.startswith("0 ")]
                assert {int(r[1]) for r in records} == set(range(count))
                first.append(records)
            updates.append(first)
        assert updates[0] == updates[1], (scene, row["mode"], row["ceiling"])
        silence = np.fromfile(prefix.with_suffix(".ess"), dtype="<f4")
        assert silence.size == 4 * count * HOP and not np.any(silence)
        tracks += 1
        total_objects += count
    assert tracks == 32
    return dict(tracks=tracks, objects=total_objects, silent_samples_tested=total_objects * 4 * HOP,
                first_frame_gain_and_position_updates_match=True)


def compare(probe, source):
    results = []
    for codec in ("simple", "aspx"):
        sources = {}
        for row in MANIFEST:
            name = row["scene"]
            if name in ("300Hz-even", "anchors-lfe", "anchors-muted") and row["mode"] == codec and row["ceiling"] == 160:
                _, frames, samples = read_track(source, row)
                sources[name] = (frames, samples)
        for layout in LAYOUTS:
            programs = {}
            startup = {}
            anchor_changes = {}
            for name, (frames, samples) in sources.items():
                objects = 1 + OBJECT_COUNTS.get(name, 1)
                cold = decode(probe, layout, frames, objects, 0, samples)
                warm = decode(probe, layout, preroll(frames, 1), objects, 1, samples)
                bits = cold.view("<u4") ^ warm.view("<u4")
                changed = bits != 0
                if name.startswith("anchors-"):
                    anchor_changes[name] = bits
                indices = np.flatnonzero(changed.any(axis=1))
                startup[name] = dict(different_f32_words_per_channel=changed.sum(axis=0).tolist(),
                                     extent=[int(indices[0]), int(indices[-1]) + 1] if len(indices) else [],
                                     peak=float(np.abs(cold - warm).max()))
                programs[name] = cold
            low = programs["300Hz-even"]
            on, muted = programs["anchors-lfe"], programs["anchors-muted"]
            assert np.any(low[:, 0]) and np.any(on[:, 0]) and not np.any(muted[:, 0])
            assert np.any(muted[:, 1:])
            delta = on[:, 1:] - muted[:, 1:]
            results.append(dict(codec=codec, layout=layout, cold_vs_one_frame=startup,
                                same_preroll_bit_changes_with_tone_and_muted_lfe=bool(np.array_equal(
                                    anchor_changes["anchors-lfe"], anchor_changes["anchors-muted"])),
                                solo_object_f32le_sha256=sha(low[:, 0].tobytes()),
                                solo_output_nonzero=np.count_nonzero(low[:, 1:], axis=0).tolist(),
                                solo_matches_object=[bool(np.array_equal(c, low[:, 0])) for c in low[:, 1:].T],
                                anchors_lfe_delta_nonzero=np.count_nonzero(delta, axis=0).tolist(),
                                anchors_lfe_delta_peak=np.abs(delta).max(axis=0).tolist()))
    return results


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("streams", type=Path)
    parser.add_argument("forge_build", type=Path)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    cache = args.forge_build.resolve()
    source = args.streams.resolve()
    with TemporaryDirectory(dir=args.output.resolve().parent) as td:
        driver, digest = build_probe(cache, Path(td))
        save(args.output, dict(object_manifest_sha256=digest,
                               matches_m5_build=digest == TOOLS["object_manifest_sha256"],
                               preroll=check_prefixes(cache / "forge-probe", source, Path(td)),
                               layouts=compare(driver, source)))
