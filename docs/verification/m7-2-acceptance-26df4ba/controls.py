"""在真实动态核心上实解 Huffman 原型的五个依赖帧向量，并重跑第 8 帧假入口。"""

import argparse
from dataclasses import replace
import json
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory

from matrix import Case, HERE, MODES, encode
from access import FILL, PROBE, ROOT, load_module, save, sha, trace
from side import read_frame
from verify import FIXES, media, mux, paired, pcm_checks


def base_frames(case, args, tmp):
    # 两或三个有声锚点提供确定的非静音核心，所有对象属性保持固定。
    scene = tmp / "source.txt"
    anchors = [(-1, 1), (1, 1), (0, 1)]
    scene.write_text("".join(
        f"object {args.inputs / 'anchors' / f'anchor-{i}.wav'}\nposition {x} {y} 0\n"
        for i, (x, y) in enumerate(anchors[:case.objects])))
    for platform, encoder in (("mac", args.encoder), ("linux", args.second_encoder)):
        out = tmp / platform
        out.mkdir()
        subprocess.run([encoder, MODES[case.mode], "--iframe-interval", "6", "--bands", str(case.bands),
                        scene, out, "160"], check=True, capture_output=True)
    files = media(tmp / "mac")
    other = media(tmp / "linux")
    assert all(path.read_bytes() == other[ext].read_bytes() for ext, path in files.items())
    raw, entries = FIXES.packets(files)
    state = {}
    return [read_frame(f, info, k, case, state, k in entries)
            for k, (f, info) in enumerate(zip(raw, trace(args.seek, raw, entries, case), strict=True))], entries


def check_vector(vector, mode, args, tmp):
    case = Case("control" + str(len(vector["rows"])), mode, bands=vector["bands"], interval=6,
                time=False, reuse=False)
    bases, entries = base_frames(case, args, tmp)
    frames, controls = [], []
    first_frames = (vector["prime_absolute"], vector["prime"], vector["current"])
    for k, frame in enumerate(bases):
        actual_bits = first_frames[k] if k < len(first_frames) else vector["absolute"]
        reference_bits = vector["prime_absolute"] if k < 2 else vector["absolute"]
        frames.append(frame.with_parameters(frame.dmx, actual_bits, frame.umx))
        controls.append(frame.with_parameters(frame.dmx, reference_bits, frame.umx))
    state, actual_rows = {}, None
    for k, (raw, info) in enumerate(zip(frames, trace(args.seek, frames, entries, case), strict=True)):
        if k in entries:
            state = {}
        selected = replace(case, sparse=k == 2 and vector["sparse"], time=k == 2,
                           absent=(k == 1 and any(vector["prior_absent"])) or (k == 2 and any(vector["absent"])))
        frame = read_frame(raw, info, k, selected, state, k in entries)
        expected = vector["prior"] if k < 2 else vector["rows"]
        assert frame.dry.rows == tuple(tuple(map(bytes, matrix)) for matrix in expected)
        if k == 1:
            assert frame.dry.present == tuple(not off for off in vector["prior_absent"])
        if k == 2:
            assert frame.dry.present == tuple(not off for off in vector["absent"])
            assert frame.dry.time_rows > 0
            actual_rows = frame.dry.time_rows
    a = mux(frames, args.pack, case, tmp, "linked")
    b = mux(controls, args.pack, case, tmp, "absolute")
    assert FIXES.packets(a) == (frames, entries) and FIXES.packets(b) == (controls, entries)
    hashes = pcm_checks(a, b, tmp, len(frames), case.samples)
    pair = paired(frames, controls, entries)
    for name, n in (("core", 5), ("full", case.objects)):
        run = subprocess.run([args.cold, name, str(n)], input=pair, capture_output=True)
        assert run.returncode == 0 and run.stdout.decode().split() == [str(len(frames)), str(len(entries))], run.stderr
    pcm = FIXES.forge_pcm(frames, tmp, case.objects)
    assert pcm == FIXES.forge_pcm(controls, tmp, case.objects) and any(pcm[0])
    return dict(frames=len(frames), entries=entries, time_rows_at_frame_2=actual_rows,
                sha256={ext: sha(f.read_bytes()) for ext, f in a.items()},
                forge_objects_sha256=sha(pcm[0]), drp_pcm=hashes)


def false_entry(args, tmp):
    case = Case("noise5", kbps=128, interval=1, time=False, reuse=False)
    for name, encoder in (("mac", args.encoder), ("linux", args.second_encoder)):
        encode(case, encoder, args.inputs, args.work, tmp / name)
    files = media(tmp / "mac")
    registry = json.loads((HERE.parent / "m7-1-b07e7f2/structure.json").read_text())
    for ext, path in files.items():
        assert path.read_bytes() == media(tmp / "linux")[ext].read_bytes()
        assert sha(path.read_bytes()) == registry["tracks"]["noise5-simple-128-b23"]["hashes"][ext]
    frames, entries = FIXES.packets(files)
    assert entries == list(range(len(frames)))
    control = load_module("m72_false_entry", PROBE / "decoder_checks.py")
    control.FILL.FORGE = args.forge
    result = control.check_access(frames, FILL.iclforge(frames, tmp, 5)["essence_f32le_sha256"], args.seek, tmp)
    assert result == registry["false_entry"]
    return result


def main():
    p = argparse.ArgumentParser(description=__doc__)
    for name in ("work", "inputs", "encoder", "second_encoder", "seek", "forge", "cold", "pack"):
        p.add_argument(name, type=lambda s: Path(s).resolve())
    args = p.parse_args()
    FILL.FORGE = args.forge
    rows = {}
    with TemporaryDirectory(dir=args.work) as wd:
        tmp = Path(wd)
        path = tmp / "vectors.json"
        subprocess.run([sys.executable, ROOT / "tools/check_ajoc_huffman.py", "--dependent-vectors", path], check=True)
        vectors = json.loads(path.read_text())
        digest = sha("".join(f"{v['name']}:{v['current']}\n" for v in vectors).encode())
        # 此哈希另由 Rust 写帧器的 dependent_ajoc_syntax_matches_the_independent_prototype 测试核对。
        assert digest == "35f1893845de486fb910dc2f12f36f2823eb7c3363cef0696e96dd4cb6f2b80a"
        for vector in vectors:
            for mode in MODES:
                label = f"{vector['name']}-{mode}"
                folder = tmp / label
                folder.mkdir()
                rows[label] = check_vector(vector, mode, args, folder)
                print(label, flush=True)
        negative = false_entry(args, tmp)
    save(args.work / "controls.json", dict(ajoc_vectors_sha256=digest, streams=rows, false_entry=negative))


if __name__ == "__main__":
    main()
