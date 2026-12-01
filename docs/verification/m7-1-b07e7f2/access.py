"""从 ICLForge 的语法边界独立还原 dry，构造同核心的绝对对照并逐入口冷启。"""

import argparse
from concurrent.futures import ThreadPoolExecutor
from functools import lru_cache
import json
import re
from pathlib import Path
import struct
import subprocess
import sys
from tempfile import TemporaryDirectory

from cases import BANDS, HERE, ROOT, Case, cases, load_module, save, sha
from structure import FILL, check_dsi, demux, sample_table, split_frame

sys.path.insert(0, str(ROOT / "tools"))
from check_ajoc_huffman import attachment_source, parse_arrays

PROBE = HERE.parent / "m7-parameter-bands-d77e186"


@lru_cache
def books():
    arrays = parse_arrays(attachment_source(ROOT / "spec"))
    result = []
    for book in ("F0", "DF"):
        prefix = "AJOC_HCB_DRY_FINE_" + book
        words = [
            format(v, f"0{n}b") for n, v in zip(arrays[prefix + "_LEN"], arrays[prefix + "_CW"], strict=True)
        ]
        result.append((words, {w: i for i, w in enumerate(words)}))
    return result


def dry_bits(data, start, c, previous):
    # TS103190-2:v1.3.1:6.2.5.2、6.2.5.3、5.7.3.2。start 为 audio_data 起算的 ajoc() 起点。
    pos = start

    def take(n):
        nonlocal pos
        bits = data[pos : pos + n]
        assert len(bits) == n
        pos += n
        return int(bits, 2)

    def symbol(codebook):
        nonlocal pos
        for n in range(1, 33):
            word = data[pos : pos + n]
            value = codebook.get(word)
            if value is not None:
                pos += n
                return value
        raise ValueError("invalid dry codeword")

    assert take(3) == 0
    present = [bool(take(1)) for _ in range(c.objects)]
    assert take(2) == 1 and take(11) == 0
    masks = []
    for exists in present:
        if exists:
            assert BANDS[take(3)] == c.bands and take(1) == 0
            masks.append([bool(take(1)) for _ in range(5)] if take(1) else None)
        else:
            masks.append(None)
    assert take(1) == 1
    begin = pos
    (f0, first), (df, difference) = books()
    zero_cost = len(f0[50]) + (c.bands - 1) * len(df[0])
    explicit = []
    silent = []
    indices = bytearray()
    for i, (exists, mask) in enumerate(zip(present, masks, strict=True)):
        nonzero = []
        for ch in range(5):
            if exists and (mask is None or mask[ch]):
                values = [symbol(first)]
                for _ in range(1, c.bands):
                    values.append((values[-1] + symbol(difference)) % 101)
            else:
                values = [50] * c.bands
            indices.extend(values)
            nonzero.append(any(q != 50 for q in values))
            explicit.append(f0[values[0]] + "".join(df[(b - a) % 101] for a, b in zip(values, values[1:])))
        silent.append(not any(nonzero))
        assert exists == (not (c.absent and previous[i] and silent[-1])), (c, i)
        expected = nonzero if c.sparse and (5 - sum(nonzero)) * zero_cost > 5 and exists else None
        assert mask == expected, (c, i, mask, expected)
    ctrl = (
        "000" + "1" * c.objects + "01" + "0" * 11 + (f"{BANDS.index(c.bands):03b}" + "00") * c.objects + "1"
    )
    return (
        pos,
        pos - begin,
        silent,
        present.count(False),
        sum(m is not None for m in masks),
        bytes(indices),
        ctrl + "".join(explicit),
    )


def trace(driver, frames, entries, c):
    sync = set(entries)
    packets = b"".join(struct.pack("<BI", k in sync, len(f)) + f for k, f in enumerate(frames))
    run = subprocess.run([driver], input=packets, capture_output=True, check=True)
    result = []
    for line in run.stdout.splitlines():
        fields = line.split()
        if fields[0] == b"H":
            k, entry, lfe, down, up, count = map(int, fields[1:])
            assert (k, entry, lfe, down, up) == (len(result), k in sync, c.lfe, 5, c.objects) and count
            result.append({})
        elif fields[-1] in (
            b"b_some_signals_inactive",
            b"b_dmx_timing",
            b"b_oamd_extension_present",
            b"var_codec_mode",
        ):
            name = fields[-1].decode()
            assert name not in result[-1], (c, name)
            result[-1][name] = (int(fields[1]), int(fields[3]))
    assert len(result) == len(frames)
    return result


def verify(work, c, seek, cold):
    mac = work / "mac" / c.key
    (sync,) = mac.glob("*.ac4")
    mp4 = sync.with_suffix(".mp4")
    hashes = {}
    for file in (sync, mp4):
        blob = file.read_bytes()
        assert blob == (work / "linux" / c.key / file.name).read_bytes(), (c, file.suffix)
        hashes[file.suffix] = sha(blob)
    frames = FILL.raw_packets(sync.read_bytes())
    iso = mp4.read_bytes()
    assert frames == demux(mp4, iso) and len(frames) == (c.samples + 3392 + 2047) // 2048
    dsi, entries = sample_table(iso, len(frames))
    if c.rate:
        check_dsi(dsi, c.rate * 1000, c.objects)
    fields = trace(seek, frames, entries, c)
    sync_set = set(entries)
    previous = [False] * c.objects
    totals = dict(core=0, dry=0, fill=0)
    absent = sparse = 0
    stream = bytearray()
    dry = bytearray()
    bits_per_frame = []
    for k, (raw, info) in enumerate(zip(frames, fields, strict=True)):
        prefix, (audio, other), fill, entry = split_frame(raw, k, bool(c.rate))
        assert entry == (k in sync_set)
        if c.rate:
            assert len(raw) == 2 * (k + 1) * c.rate * 1000 // 375 - 2 * k * c.rate * 1000 // 375
        toc = len(raw) - len(audio) - len(other) - fill
        size_field = int.from_bytes(audio[:2], "big")
        assert size_field % 2 == 0
        size = size_field >> 1
        payload = "".join(f"{v:08b}" for v in audio[2 : 2 + size])
        first, inactive = info["b_some_signals_inactive"]
        core_end, has_timing = info["b_dmx_timing"]
        extension, has_extension = info["b_oamd_extension_present"]
        assert (first, inactive, has_timing, has_extension) == ((toc + 2) * 8, 0, 1, 0)
        assert info["var_codec_mode"][1] == (c.mode == "aspx")
        start = extension + 1 - first
        end, bits, previous, off, masks, indices, explicit = dry_bits(payload, start, c, previous)
        dry.extend(indices)
        bits_per_frame.append(bits)
        totals["core"] += core_end - first
        totals["dry"] += bits
        totals["fill"] += fill * 8
        absent += off
        sparse += masks
        if off or masks:
            new = payload[:start] + explicit + payload[end:]
            new += "0" * (-len(new) % 8)
            packed = int(new, 2).to_bytes(len(new) // 8, "big")
            sub = (len(packed) << 1).to_bytes(2, "big") + packed + audio[2 + size :]
            assert len(sub) + len(other) <= 8192
            absolute = FILL.make_toc(prefix, [len(sub), len(other)]) + sub + other
        else:
            assert explicit == payload[start:end]
            absolute = raw
        stream.extend(struct.pack("<BI", entry, len(raw)) + raw + struct.pack("<I", len(absolute)) + absolute)
    log = (mac / "encoder.log").read_text()
    reported = int(re.search(r"\((\d+) bytes of dry codewords\)", log)[1])
    assert reported == (totals["dry"] + 7) // 8
    for mode, objects in (("core", 5 + c.lfe), ("full", c.objects + c.lfe)):
        run = subprocess.run([cold, mode, str(objects)], input=stream, capture_output=True)
        assert run.returncode == 0 and run.stdout.split() == [
            str(len(frames)).encode(),
            str(len(entries)).encode(),
        ], (c, mode, run.stderr)
    return dict(
        hashes=hashes,
        frames=len(frames),
        entries=len(entries),
        dependent=sorted(set(range(len(frames))) - sync_set),
        sparse_object_frames=sparse,
        absent_object_frames=absent,
        dry_indices_sha256=sha(dry),
        dry_bits_total=sum(bits_per_frame),
        dry_bits_range=[min(bits_per_frame), max(bits_per_frame)],
        mean_bytes={k: round(value / (8 * len(frames)), 3) for k, value in totals.items()},
    )


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("work", type=Path)
    p.add_argument("seek", type=Path)
    p.add_argument("cold", type=Path)
    p.add_argument("forge", type=Path)
    p.add_argument("--jobs", type=int, default=4)
    args = p.parse_args()
    work = args.work.resolve()
    matrix = cases()
    assert (work / "mac/rejections.json").read_bytes() == (work / "linux/rejections.json").read_bytes()
    cache = work / "structure-rows"
    cache.mkdir(exist_ok=True)

    def run(c):
        path = cache / (c.key + ".json")
        result = verify(work, c, args.seek.resolve(), args.cold.resolve())
        save(path, result)
        return c.key, result

    with ThreadPoolExecutor(args.jobs) as pool:
        rows = dict(pool.map(run, matrix))
    for c in matrix:
        if c.scene == "transition" and not c.rate:
            base = rows[Case(c.scene, c.mode, c.lfe, 0, c.bands).key]
            item = rows[c.key]
            assert item["dry_indices_sha256"] == base["dry_indices_sha256"]
            assert bool(item["absent_object_frames"]) == c.absent
            assert bool(item["sparse_object_frames"]) == (c.sparse and c.bands > 1)
    probe = json.loads((PROBE / "results.json").read_text())["records"]
    for old in probe:
        c = Case(old["scene"], "simple", False, old["kbps"], old["bands"])
        row = rows[c.key]
        assert row["hashes"] == {".ac4": old["sync_sha256"], ".mp4": old["mp4_sha256"]}
        for field in ("core", "dry", "fill"):
            assert abs(row["mean_bytes"][field] - old["mean_bytes"][field]) <= 0.001, (c, field)
    ctl = load_module("controls_m7", PROBE / "decoder_checks.py")
    ctl.FILL.FORGE = args.forge.resolve()
    c = Case("noise5", "simple", False, 128, 23)
    (sync,) = (work / "mac" / c.key).glob("*.ac4")
    frames = FILL.raw_packets(sync.read_bytes())
    with TemporaryDirectory(dir=work) as td:
        tmp = Path(td)
        reference = FILL.iclforge(frames, tmp, 5)["essence_f32le_sha256"]
        negative = ctl.check_access(frames, reference, args.seek.resolve(), tmp)
    save(
        work / "structure.json",
        dict(
            tracks=rows,
            matched_historical_probes=len(probe),
            false_entry=negative,
            rejections=json.loads((work / "mac/rejections.json").read_text()),
        ),
    )
    print(
        len(rows),
        "条流",
        sum(r["frames"] for r in rows.values()),
        "帧",
        sum(r["entries"] for r in rows.values()),
        "个入口",
    )
