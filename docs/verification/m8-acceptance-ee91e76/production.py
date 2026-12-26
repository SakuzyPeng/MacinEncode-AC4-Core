"""逐流验收正式矩阵，独立解析 TOC、DSI、OAMD、参数并冷启。音频质量与结构断言分列。"""

import argparse
from concurrent.futures import ProcessPoolExecutor
from dataclasses import replace
from functools import partial
import json
from pathlib import Path
import re
import subprocess
from tempfile import TemporaryDirectory
import traceback

import numpy as np

from streams import matrix, supplements, save, sha
from readback import (
    BANDS,
    Bits,
    FILL,
    FIXES,
    absolute,
    explicit,
    frequency,
    media,
    paired,
    read_stream,
    sample_table,
)
from quality import references, snr, band_errors


def dsi(data, c, *, core_channels=5):
    b = Bits(data)
    md = c.level or (1 if c.objects <= 15 else 3 if c.objects <= 17 else 7)
    rate = c.rate * 1000
    rem = 2 * rate % 375
    precision = (max(rem, 375 - rem) + 1) // 2 if rem else 0
    b.expect((3, 1), (7, 2), (1, 1), (4, 13), (9, 1), (1, 0), (2, 1 if rate else 3))
    if rate:
        b.expect((32, rate), (32, precision))
    else:
        b.expect((32, 0), (32, 0xFFFFFFFF))
    b.expect((5, 0), (8, 1))
    size = b.take(8)
    assert len(data) == size + b.pos // 8
    b.expect(
        (5, 31),
        (3, md),
        (20, 0),
        (1, 0),
        (1, 1),
        (1, 0),
        (1, 0),
        (3, 4),
        (8, 1),
        (3, 0),
        (1, 1),
        (1, 0),
        (4, core_channels - 1),
        (6, c.objects - 1),
        (4, 4),
        (3, 0),
        (1, 0),
        (1, 0),
    )
    assert not b.text[b.pos :].strip("0")


def trajectory(original, restored):
    for x, y in zip(original, restored, strict=True):
        assert x.core == y.core and x.dry.rows == y.dry.rows and x.dry.starts == y.dry.starts
        assert x.dry.ramps == y.dry.ramps and x.dialogue == y.dialogue
        for a, b in [(x.dmx, y.dmx), (x.umx, y.umx)]:
            assert a.held == b.held and b.blocks == (a.blocks or ((0, 0, a.held),))


def split_control(f, indices, entry):
    # 仅用于无 wet 的附加截片。不同对象的 dry 重建独立；两份对照沿用同一核心与全部绝对 OAMD。
    p = f.dry
    assert p.decor == 0
    active = [i in indices for i in range(len(p.rows))]
    chunks = [
        "000",
        "".join(str(int(v)) for v in active),
        f"{len(p.starts):02b}",
        "".join(f"{t:05b}{r - 1:06b}" for t, r in zip(p.starts, p.ramps)),
    ]
    for i in indices:
        chunks.append(f"{BANDS.index(p.bands[i]):03b}{int(p.coarse[i])}0")
    chunks.append("1")
    for i in indices:
        for dp, point in enumerate(p.rows[i]):
            chunks.extend(("0" if dp else "") + frequency("DRY", p.coarse[i], line) for line in point)
    return f.with_parameters(explicit(f.dmx, entry, False), "".join(chunks), explicit(f.umx, entry, False))


def cold_groups(raw, fs, entries, c, args, tmp):
    assert not c.lfe and all(f.dry.decor == 0 for f in fs)
    FILL.FORGE = args.forge

    def objects(packets):
        FILL.iclforge(packets, tmp, c.objects)
        return np.fromfile(tmp / "icl.ess", dtype="<f4").reshape(len(packets), c.objects, 2048)

    for parity in (0, 1):
        selected = list(range(parity, c.objects, 2))
        ref = [split_control(f, selected, k in entries) for k, f in enumerate(fs)]
        rr = read_stream(ref, entries, replace(c, rate=0, linked=False), args.seek)
        for x, y in zip(fs, rr, strict=True):
            assert y.core == x.core and y.dry.starts == x.dry.starts and y.dry.ramps == x.dry.ramps
            assert all(x.dry.rows[i] == y.dry.rows[i] for i in selected)
            for src, out in [(x.dmx, y.dmx), (x.umx, y.umx)]:
                assert out.blocks == (src.blocks or ((0, 0, src.held),))
        if not parity:
            result = subprocess.run(
                [args.cold, "core", "5", "--settled-resends"],
                input=paired(raw, ref, entries),
                check=True,
                capture_output=True,
            )
            assert result.stdout.split() == [str(len(raw)).encode(), str(len(entries)).encode()]
        for begin, end in zip(entries, [*entries[1:], len(raw)], strict=True):
            assert np.array_equal(objects(raw[begin:end])[:, selected], objects(ref[begin:end])[:, selected])


def measure(c, args, tmp):
    stages = (supplements() if args.supplement else matrix())[c]
    mac, linux = (args.work / os / c.key for os in ("mac", "linux"))
    rows = [json.loads((d / "result.json").read_text()) for d in (mac, linux)]
    assert rows[0] == rows[1], (c.key, "platform")
    row = dict(rows[0])
    if "rejected" in row:
        return row
    files = media(mac)
    for ext, p in files.items():
        blob = p.read_bytes()
        assert blob == media(linux)[ext].read_bytes() and sha(blob) == row["hashes"][ext]
    raw, entries = FIXES.packets(files)
    assert len(raw) == (3392 + c.samples + 2047) // 2048
    config, stss = sample_table(files[".mp4"].read_bytes(), len(raw))
    assert stss == entries
    dsi(config, c)
    fs = read_stream(raw, entries, c, args.seek)
    row.update(
        frames=len(fs),
        entries=entries,
        core_sha256=sha("".join(f.core for f in fs).encode()),
        oamd_sha256=sha("".join(f.dmx.wire + f.umx.wire for f in fs).encode()),
    )
    counts = np.sum([f.dry.counts for f in fs], axis=0)
    row["huffman_counts"] = counts.tolist()
    log = (mac / "encoder.log").read_text()
    for i, kind in enumerate(["dry", "wet"]):
        if i and not fs[0].dry.decor:
            continue
        assert int(re.search(rf"(\d+) bytes of {kind} codewords", log)[1]) == (int(counts[0, i]) + 7) // 8
    if c.linked:
        try:
            reference = [absolute(f, k in entries, c.lfe) for k, f in enumerate(fs)]
            restored = read_stream(reference, entries, replace(c, rate=0, linked=False), args.seek)
            trajectory(fs, restored)
            pair = paired(raw, reference, entries)
            for mode, n in [("core", 5 + c.lfe), ("full", c.objects + c.lfe)]:
                r = subprocess.run(
                    [args.cold, mode, str(n), "--settled-resends"], input=pair, capture_output=True
                )
                assert r.returncode == 0 and r.stdout.split() == [
                    str(len(raw)).encode(),
                    str(len(entries)).encode(),
                ], r.stderr
            row["cold_pcm_entries"] = len(entries)
        except AssertionError as e:
            if (
                c.scene == "slice15"
                and len(e.args) == 1
                and isinstance(e.args[0], list)
                and sum(e.args[0]) > 8192
            ):
                cold_groups(raw, fs, entries, c, args, tmp)
                row.update(cold_pcm_entries=len(entries), grouped_absolute=True, unsplit_substreams=e.args[0])
            else:
                raise
    if 5 in stages:
        points = np.stack(
            [
                np.array([[list(ch) for ch in dp[:5]] for dp in obj], dtype=float)
                for f in fs
                for obj in f.dry.rows
            ]
        ).reshape(len(fs), c.objects, -1, 5, c.bands)
        seq = points.transpose(0, 2, 1, 3, 4).reshape(-1, c.objects, 5, c.bands)
        row["delta_index_rms"] = np.round(np.sqrt(np.mean(np.diff(seq, axis=0) ** 2, axis=0)), 4).tolist()
        flags = counts[1, 0]
        row["time_fraction"] = float(counts[2, 0] / flags) if flags else None
    FILL.FORGE = args.forge
    report = FILL.iclforge(raw, tmp, c.objects + c.lfe)
    row["forge_objects_sha256"] = report["essence_f32le_sha256"]
    row["forge_mix_sha256"] = sha((tmp / "icl.mix").read_bytes())
    src, down = references(args.work / "inputs", c.scene)
    pcm = np.fromfile(tmp / "icl.ess", dtype="<f4").reshape(len(raw), c.objects + c.lfe, 2048)
    obj = pcm.transpose(1, 0, 2).reshape(c.objects + c.lfe, -1)[int(c.lfe) :, 3361 : 3361 + c.samples]
    assert obj.shape == src.shape and np.isfinite(obj).all()
    row["object_snr_db"] = [round(snr(s, p), 5) for s, p in zip(src, obj, strict=True)]
    row["object_third_octave_db"] = [band_errors(s, p) for s, p in zip(src, obj, strict=True)]
    if c.scene in ("jump15", "event5") and 2 in stages:
        jumps = {
            int(line.split()[1])
            for line in (args.work / "inputs" / c.scene / "scene.txt").read_text().splitlines()
            if line.startswith("event ")
        }
        row["jump_frames_snr_db"] = {
            str(k): [
                round(snr(s[k * 2048 : (k + 1) * 2048], p[k * 2048 : (k + 1) * 2048]), 5)
                for s, p in zip(src, obj, strict=True)
            ]
            for k in sorted({t // 2048 for t in jumps})
        }
    if c.scene == "pair":
        win = slice(16384, c.samples - 8192)
        row["pair_corr"] = float(np.corrcoef(obj[:2, win])[0, 1])
        row["energy_db"] = (10 * np.log10((obj**2).sum(axis=1) / (src**2).sum(axis=1))).tolist()
    if c.scene.startswith("tone"):
        markers = np.exp(-2j * np.pi / 48000 * np.outer(375 + 187.5 * np.arange(c.objects), np.arange(16384)))
        amp = np.abs(obj[:, 8192:24576] @ markers.T)
        row["strongest_source_per_object"] = np.argmax(amp, axis=1).tolist()
        data = json.loads(subprocess.check_output(["mediainfo", "--Output=JSON", files[".mp4"]]))
        info = next(t for t in data["media"]["track"] if t["@type"] == "Audio")["extra"]
        row["mediainfo"] = [info["Presentation"][0]["PresentationLevel"], info["Substream"][0]["ChannelMode"]]
        gpac = subprocess.run(["MP4Box", "-info", files[".mp4"]], capture_output=True, text=True, check=True)
        row["mp4box_info_codecs"] = re.search(r"RFC6381 Codec Parameters: (\S+)", gpac.stderr + gpac.stdout)[
            1
        ]
    row["drp"] = {}
    for mode in ("core", "objects"):
        pcm = FIXES.drp_pcm(files[".ac4"], tmp, mode)
        assert pcm.shape == ((len(raw) + 2) * 2048, 6)
        prog = pcm[3392 : 3392 + c.samples].astype(float).T / 32768
        metrics = dict(sha256=sha(pcm.tobytes()), nonzero=int(np.count_nonzero(prog)))
        if 7 in stages:
            # 五路全带的总信号/误差能量。LFE 单列，不混入全带 SNR。
            metrics["mix_snr_db"] = round(snr(down, prog[[0, 1, 2, 4, 5]]), 5) if metrics["nonzero"] else None
        row["drp"][mode] = metrics
    return row


def worker(c, args):
    dest = args.work / "production" / (c.key + ".json")
    if dest.exists() and "failure" not in json.loads(dest.read_text()):
        return
    try:
        with TemporaryDirectory(dir=args.work) as wd:
            row = measure(c, args, Path(wd))
    except Exception:
        row = {"failure": traceback.format_exc()}
    save(dest, row)
    print(c.key, row.get("failure", row.get("cold_failure", "ok")), flush=True)


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    for name in ["work", "seek", "forge", "cold"]:
        p.add_argument(name, type=lambda x: Path(x).resolve())
    p.add_argument("--jobs", type=int, default=5)
    p.add_argument("--supplement", action="store_true")
    args = p.parse_args()
    (args.work / "production").mkdir(exist_ok=True)
    cases = supplements() if args.supplement else matrix()
    with ProcessPoolExecutor(args.jobs) as pool:
        list(pool.map(partial(worker, args=args), cases))
    for c in cases:
        result = json.loads((args.work / "production" / f"{c.key}.json").read_text())
        if "failure" in result:
            raise SystemExit(f"{c.key}: {result['failure']}")
