"""在 ICLForge 给出的字段边界独立读 dry 索引，并用原核心或原参数重组静态 M3 对照。"""
from collections import defaultdict
from dataclasses import dataclass
from functools import lru_cache
from pathlib import Path
import struct
import subprocess
import sys
from types import SimpleNamespace

import numpy as np

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
sys.path.insert(0, str(HERE.parent / "m7-1-b07e7f2"))
from access import books, dry_bits
from structure import FILL, demux, sample_table
from replay import save, sha

sys.path.insert(0, str(HERE.parent / "m2-followup-52e031c"))
from common import forge, packed
from check_m3_levels import render
import gen_spec_tables as tables


@lru_cache
def band_map():
    spec = ROOT / "spec"
    pdf = tables.verified_bytes(spec, tables.load_documents(spec), tables.PART2_PDF)
    mapping, counts = tables.page_texts(pdf, (tables.PAGE_PART2_TABLE_28, tables.PAGE_PART2_TABLE_78))
    return np.array(tables.parse_ajoc_band_mapping(mapping, tables.parse_ajoc_band_counts(counts))[0])


def dense_bits(indices, start_slot=0, ramp=1):
    (first, _), (delta, _) = books()
    rows = []
    for columns in indices.tolist():
        for q in columns:
            rows.append(first[q[0]] + "".join(delta[(b - a) % 101] for a, b in zip(q, q[1:])))
    header = "000" + "1" * len(indices) + "01" + f"{start_slot:05b}{ramp - 1:06b}" + "00000" * len(indices) + "1"
    return header + "".join(rows)


@dataclass
class Frame:
    prefix: str
    core: str
    dry: str
    after_dry: str
    metadata: bytes
    presentation: bytes
    indices: np.ndarray
    entry: bool
    asf: list[str]

    def assemble(self, *, dry=None, core=None):
        data = packed((self.core if core is None else core) + (self.dry if dry is None else dry) + self.after_dry)
        audio = (len(data) << 1).to_bytes(2, "big") + data + self.metadata
        sizes = [len(audio), len(self.presentation)]
        assert sum(sizes) <= 8192
        return FILL.make_toc(self.prefix, sizes) + audio + self.presentation


def read_frame(raw, header, fields, allow_timing_probe):
    k, entry, objects, offset, size, audio_size = header
    prefix = "".join(f"{b:08b}" for b in raw[:10])  # 静态 5.0、无 wait_frames 的第一个索引表位为 80
    assert int(prefix[2:12], 2) == k and int(prefix[69:73], 2) + 1 == objects
    audio = raw[offset:offset + size]
    assert int.from_bytes(audio[:2], "big") == 2 * audio_size
    bits = "".join(f"{b:08b}" for b in audio[:2 + audio_size])
    (start, _, decorr), = fields["ajoc_num_decorr"]
    (de, _, cfg), = fields["b_dmx_de_cfg"]
    (umx, _, timing), = fields["b_umx_timing"]
    (blocks_at, _, blocks), = fields["num_obj_info_blocks"]
    assert (decorr, cfg, timing) == (0, 1, 1) and blocks_at > umx
    assert bits[de:umx] == "1" + "0" * (3 + objects)
    assert len(fields["add_table_data"]) == objects * blocks
    last, width, _ = fields["add_table_data"][-1]
    end = last + width
    assert 0 <= len(bits) - end < 8 and not bits[end:].strip("0")
    c = SimpleNamespace(objects=objects, sparse=False, absent=False, bands=23)
    timing_at = start + 3 + objects + 2
    slot = int(bits[timing_at:timing_at + 5], 2)
    ramp = 1 + int(bits[timing_at + 5:timing_at + 11], 2)
    assert allow_timing_probe or (slot, ramp) == (0, 1)
    # M7 的读回器仅接收 (0, 1)。受控斜坡只替换这 11 位，保留所有 Huffman 位和读回偏移。
    normalized = bits[:timing_at] + "0" * 11 + bits[timing_at + 11:]
    stop, _, _, _, _, values, explicit = dry_bits(normalized, start, c, [False] * objects)
    assert stop == de and explicit == normalized[start:de]
    indices = np.frombuffer(values, dtype=np.uint8).reshape(objects, 5, 23)

    # TS103190-1:v1.4.1:4.2.6.7、4.2.7.1、4.2.7.3。两个声道依次传 sf_info，再依次传 sf_data。
    info = [pos for pos, n, value in fields["b_long_frame"] if (n, value) == (1, 1)]
    ends = [pos + 1 for pos, n, value in fields["b_snf_data_exists"] if (n, value) == (1, 0)]
    assert len(info) == len(ends) == 5 and ends[-1] == start
    starts = [info[1] + 7, ends[0], info[3] + 7, ends[2], info[4] + 7]
    asf = [bits[p:p + 7] + bits[s:e] for p, s, e in zip(info, starts, ends, strict=True)]
    frame = Frame(prefix, bits[16:start], bits[start:de], bits[de:end], audio[2 + audio_size:],
                  raw[offset + size:], indices, bool(entry), asf)
    assert frame.assemble() == raw and dense_bits(indices, slot, ramp) == frame.dry
    return frame


def parse(trace, frames, *, allow_timing_probe=False):
    packets = b"".join(struct.pack("<I", len(raw)) + raw for raw in frames)
    lines = subprocess.run([trace], input=packets, capture_output=True, check=True).stdout.decode().splitlines()
    headers, fields = [], []
    for line in lines:
        name, *values = line.split()
        row = tuple(map(int, values))
        if name == "frame":
            headers.append(row)
            fields.append(defaultdict(list))
        else:
            fields[-1][name].append(row)
    return [read_frame(raw, header, f, allow_timing_probe) for raw, header, f in zip(frames, headers, fields, strict=True)]


def track(trace, scene):
    data = scene.with_suffix(".mp4").read_bytes()
    raw = FILL.raw_packets(scene.with_suffix(".ac4").read_bytes())
    assert raw == demux(scene.with_suffix(".mp4"), data)
    dsi, entries = sample_table(data, len(raw))
    frames = parse(trace, raw)
    assert all(int(f.prefix[2:12], 2) == k % 1024 for k, f in enumerate(frames))
    assert [k for k, f in enumerate(frames) if f.entry] == entries
    return raw, frames, dsi


def sync_file(path, frames):
    stream = b"".join(FILL.sync(raw) for raw in frames)
    assert FILL.raw_packets(stream) == frames
    path.write_bytes(stream)
    return sha(stream)
