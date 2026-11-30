"""核对逐帧记录、同步帧、MP4、ICLForge 随机访问和历史固定量化输出。"""

import argparse
from collections import Counter
import json
from pathlib import Path
import struct
import subprocess

from replay import Case, VERIFICATION, cases, load_module, save, sha

FILL = load_module("fill", VERIFICATION / "m6-fill-area-cb7c5fc-replay.py")
CROP = Case("crop", "simple", 113250, 15, 2048, "first")


class Bits:
    def __init__(self, data):
        self.text = "".join(f"{byte:08b}" for byte in data)
        self.pos = 0

    def take(self, width):
        part = self.text[self.pos:self.pos + width]
        assert len(part) == width
        self.pos += width
        return int(part, 2)

    def expect(self, *fields):
        for width, expected in fields:
            actual = self.take(width)
            assert actual == expected, (self.pos - width, actual, expected)


def split_frame(raw, k, cbr):
    # TS103190-2:v1.3.1:6.2.1.1、6.2.1.9。固定拓扑在索引表前占 85 位，CBR 另写 3 位。
    b = Bits(raw[:24])
    b.expect((2, 2), (10, k), (1, int(cbr)))
    if cbr:
        b.expect((3, 0))
    b.expect((1, 1), (4, 13))
    entry = bool(b.take(1))
    b.pos = 88 if cbr else 85
    prefix = b.text[:b.pos]
    b.expect((2, 2))
    sizes = []
    for _ in range(2):
        extended, low = b.take(1), b.take(10)
        high = 0
        if extended:
            high = b.take(2)
            while b.take(1):
                high = 4 * (high + 1) + b.take(2)
        sizes.append(low + 1024 * high)
    toc = FILL.make_toc(prefix, sizes)
    assert raw.startswith(toc) and min(sizes) > 0 and sum(sizes) <= 8192
    beg = len(toc)
    mid, end = beg + sizes[0], beg + sum(sizes)
    assert end <= len(raw) and not any(raw[end:])
    assert cbr or end == len(raw)
    normalized = prefix[:12] + "0" + prefix[16:] if cbr else prefix
    return normalized, (raw[beg:mid], raw[mid:end]), len(raw) - end, entry


def boxes(data):
    pos = 0
    while pos < len(data):
        size, kind = struct.unpack_from(">I4s", data, pos)
        assert 8 <= size <= len(data) - pos
        yield kind, data[pos + 8:pos + size]
        pos += size


def child(data, kind):
    result, = [body for tag, body in boxes(data) if tag == kind]
    return result


def sample_table(mp4, n):
    stbl = mp4
    for tag in (b"moov", b"trak", b"mdia", b"minf", b"stbl"):
        stbl = child(stbl, tag)
    stsd = child(stbl, b"stsd")
    assert struct.unpack_from(">II", stsd) == (0, 1)
    dac4 = child(child(stsd[8:], b"ac-4")[28:], b"dac4")
    tables = [body for tag, body in boxes(stbl) if tag == b"stss"]
    if not tables:
        return dac4, list(range(n))
    body, = tables
    flags, count = struct.unpack_from(">II", body)
    assert flags == 0 and len(body) == 8 + 4 * count
    return dac4, [i - 1 for i in struct.unpack_from(f">{count}I", body, 8)]


def check_dsi(data, rate, objects):
    # TS103190-2:v1.3.1:E.7.1、E.10.1、E.11。读到 presentation 级可选码率信息标志及尾部。
    b = Bits(data)
    b.expect((3, 1), (7, 2), (1, 1), (4, 13), (9, 1), (1, 0), (2, 1), (32, rate))
    remainder = 2 * rate % 375
    precision = (max(remainder, 375 - remainder) + 1) // 2 if remainder else 0
    b.expect((32, precision), (5, 0), (8, 1))
    size = b.take(8)
    assert len(data) == size + b.pos // 8
    b.expect((5, 31), (3, 1), (20, 0), (1, 0), (1, 1), (1, 0), (1, 0))
    b.expect((3, 4), (8, 1), (3, 0), (1, 1), (1, 0), (4, 4), (6, objects - 1))
    b.expect((4, 4), (3, 0), (1, 0), (1, 0))  # content、预虚拟化、EMDF、presentation bitrate、alternative
    assert not b.text[b.pos:].strip("0")
    return precision


def demux(path, data):
    output = subprocess.check_output([
        "ffprobe", "-v", "error", "-ignore_editlist", "1", "-select_streams", "a:0",
        "-show_packets", "-show_entries", "packet=pos,size", "-of", "json", path,
    ])
    result = []
    for row in json.loads(output)["packets"]:
        start, size = int(row["pos"]), int(row["size"])
        assert 0 <= start < start + size <= len(data)
        result.append(data[start:start + size])
    return result


def records(file):
    data = file.read_bytes()
    pos = 0
    while pos < len(data):
        offset, fill, size = struct.unpack_from("<BII", data, pos)
        pos += 9
        assert 0 < size <= len(data) - pos
        yield offset, fill, data[pos:pos + size]
        pos += size


def seek_fields(driver, frames, entries, case):
    sync = set(entries)
    packets = b"".join(struct.pack("<BI", k in sync, len(raw)) + raw for k, raw in enumerate(frames))
    output = subprocess.run([driver], input=packets, capture_output=True, check=True).stdout
    headers, factors, codec_modes = [], [], []
    current = -1
    for line in output.splitlines():
        fields = line.split()
        if fields[0] == b"H":
            number, entry, lfe, core, objects, count = map(int, fields[1:])
            current += 1
            assert (number, entry, lfe, core, objects) == (current, current in sync, case.lfe, 5, case.objects)
            assert count > 0
            headers.append(count)
            factors.append([])
        elif fields[-1] == b"var_codec_mode":
            assert int(fields[3]) == (case.mode == "aspx")
            codec_modes.append(current)
        elif fields[-1] == b"reference_scale_factor":
            factors[current].append(int(fields[3]))
    assert len(headers) == len(frames) and codec_modes == list(range(len(frames)))
    assert all(len(row) == 5 + case.lfe for row in factors)
    return sum(headers), factors


def fixed_source(work, case):
    if case.group == "lfe":
        return work / "mac/noise5-lfe-aspx-fixed/noise5-lfe.ac4"
    return work / "fixed-mac" / f"{case.mode}-160" / (case.scene + ".ac4")


def verify_track(work, driver, case):
    prefix = case.group == "first"
    rate = case.rate_bps
    mac = work / "prefix" if prefix else work / "mac" / case.key
    linux = work / "prefix-linux" if prefix else work / "linux" / case.key
    blobs = {}
    for ext in ("ac4", "mp4"):
        filename = f"{case.scene}.{ext}"
        blobs[ext] = (mac / filename).read_bytes()
        assert blobs[ext] == (linux / filename).read_bytes(), (case.key, ext)
    frames = FILL.raw_packets(blobs["ac4"])
    assert len(frames) == (1 if prefix else (case.samples + 3392 + 2047) // 2048)
    assert frames == demux(mac / f"{case.scene}.mp4", blobs["mp4"])
    dac4, entries = sample_table(blobs["mp4"], len(frames))
    precision = check_dsi(dac4, rate, case.objects)
    declared = []
    fills, offsets = [], []
    path = work / "crop-complete.record" if prefix else work / "records" / case.key
    measured = list(records(path))
    if prefix:
        measured = measured[:1]
    fixed = None
    if case.group in ("nonbinding", "lfe"):
        fixed = FILL.raw_packets(fixed_source(work, case).read_bytes())
        assert len(fixed) == len(frames)
    for k, (raw, (offset, reported_fill, shadow)) in enumerate(zip(frames, measured, strict=True)):
        assert raw == shadow
        assert len(raw) == (2 * (k + 1) * rate) // 375 - (2 * k * rate) // 375
        toc, subs, fill, entry = split_frame(raw, k, True)
        assert fill == reported_fill
        if entry:
            declared.append(k)
        if case.group == "nonbinding":
            old_toc, old_subs, _, _ = split_frame(fixed[k], k, False)
            assert offset == 0 and toc == old_toc and subs == old_subs, (case.key, k)
        fills.append(fill)
        offsets.append(offset)
    assert entries == declared and entries[0] == 0
    assert abs(375 * sum(map(len, frames)) - 2 * rate * len(frames)) <= 2 * len(frames) * precision
    fields, factors = seek_fields(driver, frames, entries, case)
    row = dict(scene=case.scene, mode=case.mode, target_bps=rate, frames=len(frames),
               ac41_sha256=sha(blobs["ac4"]), mp4_sha256=sha(blobs["mp4"]),
               raw_bytes=sum(map(len, frames)), dsi_precision_bps=precision,
               finite_average_bps=round(375 * sum(map(len, frames)) / (2 * len(frames)), 6),
               raw_frame_sizes=sorted(set(map(len, frames))), access_points=len(entries),
               dependent_frame_indices=sorted(set(range(len(frames))) - set(entries)),
               syntax_fields=fields, offset_histogram=dict(sorted(Counter(offsets).items())),
               fill_bytes_range=[min(fills), max(fills)], fill_bytes_total=sum(fills))
    if case.group == "lfe":
        over = [k for k, raw in enumerate(fixed) if len(raw) > 4096]
        assert len(over) == 97 and max(map(len, fixed)) == 7847
        assert over == [k for k, offset in enumerate(offsets) if offset > 0]
        row["fixed_frames_over_budget"] = len(over)
    if fixed:
        row["fixed_max_frame_bytes"] = max(map(len, fixed))
    if case.group == "ceiling":
        assert offsets[0] > 0 and factors[0].count(255) == 4
        row["first_frame"] = dict(offset=offsets[0], fill=fills[0], reference_scale_factors=factors[0])
    if prefix:
        assert offsets == [41] and fills == [0] and len(frames[0]) == 604
        row["first_frame"] = dict(offset=41, fill=0, reference_scale_factors=factors[0])
    return row


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("work", type=Path)
    p.add_argument("seek_driver", type=Path)
    args = p.parse_args()
    rows = [verify_track(args.work.resolve(), args.seek_driver.resolve(), case) for case in [*cases(), CROP]]
    save(args.work / "structure.json", rows)
    print(len(rows), "条流或首帧", sum(r["frames"] for r in rows), "帧",
          sum(r["access_points"] for r in rows), "个随机访问入口")
