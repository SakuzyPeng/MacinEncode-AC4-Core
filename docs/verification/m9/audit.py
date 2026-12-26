"""M9 的独立检查。依赖历史读回工具、规范附件和单独构建的 ICLForge probe。"""

import hashlib
import itertools
import json
import struct
import subprocess
import sys
from dataclasses import dataclass, field
from pathlib import Path

import numpy as np

HERE = Path(__file__).resolve().parent
HISTORY = HERE.parent
ROOT = HISTORY.parents[1]
sys.path.insert(0, str(HISTORY / "m8-acceptance-ee91e76"))

from production import dsi
from readback import FIXES, parse, sample_table

if not __debug__:
    raise RuntimeError("验证程序不能在 python -O 下运行")


def sha(data):
    return hashlib.sha256(data).hexdigest()


def save(path, data):
    path.write_text(json.dumps(data, ensure_ascii=False, allow_nan=False, indent=1) + "\n")


# 取自 M4 外部样本读回。与编码器的布局和声像计算相互独立。
GRID = {
    int(n): tuple(map(tuple, rows))
    for n, rows in json.loads((HISTORY / "m4-core-grid-11a43f0.json").read_text())[
        "positions_by_fullband_core_width"
    ].items()
}


def minimum(width, objects):
    # TS103190-2:v1.3.1:6.3.2.2.3 表 55，含对象。独立 LFE 不计轨。
    for tracks, count, level in [(6, 15, 1), (8, 15, 2), (10, 17, 3)]:
        if width <= tracks and objects <= count:
            return level
    return 7


@dataclass(frozen=True)
class Spec:
    width: int
    objects: int
    level: int
    lfe: bool = False
    mode: str = "simple"
    rate: int = 0
    bands: int = 23
    options: tuple = ()
    linked: bool = False  # 使用 OAMD 复用


@dataclass
class Trace:
    entry: int
    lfe: int
    width: int
    objects: int
    level: int
    streams: int
    audio: int
    fields: list = field(default_factory=list)
    core: list = field(default_factory=list)
    upmix: list = field(default_factory=list)

    def get(self, name):
        return [(pos, value) for pos, _, value, key in self.fields if key == name]

    def one(self, name):
        (value,) = self.get(name)
        return value

    def elements(self, raw, external):
        # TS103190-2:v1.3.1:6.2.4.4。按元素头和每列 ASF 结束位核对边界。
        n = self.width
        assert n in GRID and 1 <= self.objects <= 20
        assert self.level == 4 or self.level in (1, 2, 3, 7) and self.level >= minimum(n, self.objects)
        assert self.streams >= 2 and 0 <= self.audio < self.streams
        bits = "".join(f"{x:08b}" for x in raw)
        for pos, count, value, name in self.fields:
            assert 0 < count and pos + count <= len(bits)
            assert int(bits[pos : pos + count], 2) == value, (pos, name, value)
        start, aspx = self.one("var_codec_mode")
        end, _ = self.one("b_dmx_timing")
        config, coding = self.one("var_coding_config")
        if external:
            # 外部样本可以采用三声道元素和立体声联合编码。
            assert start < config < end
            return
        assert self.streams == 2 and self.audio == 0 and coding == 0
        pairs = self.get("b_enable_mdct_stereo_proc")
        mono, frontend = self.one("spec_frontend")
        assert len(pairs) == n // 2 and not any(v for _, v in pairs) and frontend == 0
        assert start < pairs[0][0] < config and pairs[-1][0] == config + 1
        assert len(self.get("b_compand_on")) == int(aspx and n <= 5)
        assert len(self.get("aspx_start_freq")) == int(aspx and self.entry)
        if aspx and self.entry:
            assert self.one("aspx_interpolation")[1] == int(n == 5)
        assert len(self.get("aspx_xover_subband_offset")) == aspx * self.entry * (n // 2 + 1)
        assert len(self.get("aspx_balance")) == aspx * (n // 2)
        assert len(self.get("aspx_int_class")) == aspx * n
        assert len(self.get("reference_scale_factor")) == len(self.get("max_sfb")) == n + self.lfe
        stops = [p + 1 for p, v in self.get("b_snf_data_exists") if not v]
        assert len(stops) == n + self.lfe
        if self.lfe:
            assert stops.pop(0) == pairs[0][0]
        # 配置位之前有 floor(n/2)-1 对。之后是一对和一个中置。
        next_headers = [p for p, _ in pairs[1:-1]] + [config, mono]
        assert stops[1::2] == next_headers
        if aspx:
            first = self.get("aspx_xover_subband_offset" if self.entry else "aspx_int_class")[0][0]
            assert stops[-1] == first < end
        else:
            assert stops[-1] == end
        assert all(start < a < b <= end for a, b in itertools.pairwise(stops))


def packets(probe, raw, entries=None, prefix=None):
    """一次完整解析与逐实际入口重启解析，按需同时解码核心与上混。"""
    if not raw:
        raise ValueError("no frames")
    entry_set = set(entries or [])
    body = b"".join(
        struct.pack("<BI", 2 if entries is None else k in entry_set, len(x)) + x for k, x in enumerate(raw)
    )
    out = subprocess.check_output([probe] + ([] if prefix is None else [prefix]), input=body)
    frames = []
    for line in out.decode().splitlines():
        kind, *values = line.split()
        if kind == "H":
            i, *header = map(int, values)
            assert i == len(frames)
            frames.append(Trace(*header))
        elif kind == "F":
            frames[-1].fields.append((*map(int, values[:3]), values[3]))
        else:
            assert kind in ("C", "U")
            target = frames[-1].core if kind == "C" else frames[-1].upmix
            target.append((*map(int, values[:3]), *map(float, values[3:])))
    for k, (trace, packet) in enumerate(zip(frames, raw, strict=True)):
        if entries is not None:
            assert trace.entry == (k in entry_set)
        try:
            trace.elements(packet, entries is None)
        except (ValueError, AssertionError) as e:
            raise ValueError(f"frame {k} element check failed") from e
    return frames


def coordinates(traces):
    """用实际交付给渲染器的属性核对全带对象的列序。"""
    first = traces[0]
    positions = GRID[first.width]
    seen = set()
    for f in traces:
        assert f.width == first.width and f.lfe == first.lfe
        for obj, _, _, gain, x, y, z in f.core:
            q = obj - f.lfe
            if q >= 0:
                expected = np.array(positions[q]) / [62, 62, 15]
                assert gain == 0 and np.max(abs(expected - [x, y, z])) < 1e-6, (q, expected, x, y, z)
                seen.add(q)
    assert seen == set(range(first.width))


def pcm(prefix, count, frames, mode="core"):
    samples = np.fromfile(f"{prefix}.{mode}", dtype="<f4").reshape(frames, count, 2048)
    assert np.isfinite(samples).all()
    return samples.transpose(1, 0, 2).reshape(count, -1)


def inspect(probe, ac4, spec, prefix):
    """两种封装、两份 OAMD、帧预算、矩阵和独立入口。"""
    files = {ext: ac4.with_suffix(ext) for ext in (".ac4", ".mp4")}
    raw, entries = FIXES.packets(files)
    config, sync = sample_table(files[".mp4"].read_bytes(), len(raw))
    assert sync == entries
    dsi(config, spec, core_channels=spec.width)
    traces = packets(probe, raw, entries, prefix)
    positions = tuple((0, xyz) for xyz in GRID[spec.width])
    state, cold, parsed = {}, {}, []
    for k, (packet, t) in enumerate(zip(raw, traces, strict=True)):
        assert (t.width, t.objects, t.level, t.lfe) == (spec.width, spec.objects, spec.level, spec.lfe)
        fields = {
            name: t.one(name)
            for name in (
                "b_some_signals_inactive",
                "var_codec_mode",
                "b_dmx_timing",
                "b_oamd_extension_present",
            )
        }
        if t.entry:
            cold = {}

        current, fresh = (
            parse(packet, fields, k, spec, prev, bool(t.entry), core_channels=spec.width)
            for prev in (state, cold)
        )
        assert fresh == current, ("cold syntax", k)
        assert current.dmx.held[t.lfe :] == positions
        parsed.append(current)
    if prefix is not None:
        coordinates(traces)
    return raw, entries, parsed
