"""独立读回两个数据点的 dry/wet 系数、逐对象带数、两份 OAMD；生成保留核心谱的绝对参数对照。"""

from dataclasses import dataclass, replace
from functools import lru_cache
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / "docs/verification/m7-2-acceptance-26df4ba"))
from verify import FILL, FIXES as FIXES, media as media, mux as mux, paired as paired, trace
from side import read_oamd, Frame
from structure import Bits, sample_table as sample_table
from access import BANDS, attachment_source, parse_arrays
from check_ajoc_huffman import subband_bands


@lru_cache(None)
def mapping():
    return subband_bands(ROOT / "spec", list(BANDS))


@lru_cache(None)
def book(kind, coarse, axis):
    a = tables()
    key = f"AJOC_HCB_{kind}_{'COARSE' if coarse else 'FINE'}_{axis}"
    words = [format(v, f"0{n}b") for v, n in zip(a[key + "_CW"], a[key + "_LEN"], strict=True)]
    lookup = {w: i for i, w in enumerate(words)}
    quick = {}
    for w, i in lookup.items():
        if len(w) <= 8:
            for tail in range(1 << (8 - len(w))):
                quick[format((int(w, 2) << (8 - len(w))) + tail, "08b")] = i, len(w)
    return words, lookup, quick


@lru_cache(None)
def tables():
    return parse_arrays(attachment_source(ROOT / "spec"))


def symbol(b, cb):
    pos = b.pos
    fast = cb[2].get(b.text[pos : pos + 8])
    if fast is not None:
        i, n = fast
        b.pos += n
        return i
    for n in range(1, 33):
        w = b.text[pos : pos + n]
        if len(w) == n and w in cb[1]:
            b.pos += n
            return cb[1][w]
    raise ValueError(f"invalid code at bit {pos}")


def levels(kind, coarse):
    return (51 if coarse else 101) if kind == "DRY" else (21 if coarse else 41)


def frequency(kind, coarse, row):
    n = levels(kind, coarse)
    first, delta = (book(kind, coarse, ax)[0] for ax in ("F0", "DF"))
    return first[row[0]] + "".join(delta[(b - a) % n] for a, b in zip(row, row[1:]))


@dataclass
class Parameters:
    decor: int
    starts: tuple
    ramps: tuple
    present: tuple
    bands: tuple
    coarse: tuple
    masks: tuple
    rows: tuple  # 对象、数据点、dry/wet 行、参数带；索引按实际量化方式
    counts: tuple  # dry/wet 的总位数、含 diff_type 的行数与其中的时间差分行数
    absolute: str
    wire: str


def parameters(b, objects, stream_bands, default_coarse, previous, core_channels=5):
    start = b.pos
    decor = b.take(3)
    b.expect(*[(1, 1)] * decor)
    present = tuple(bool(b.take(1)) for _ in range(objects))
    points = b.take(2)
    assert points in (1, 2)
    timing = [(b.take(5), 1 + b.take(6)) for _ in range(points)]
    starts, ramps = map(tuple, zip(*timing))
    assert list(starts) == sorted(set(starts))
    bands, coarse, masks = [], [], []
    for active in present:
        bands.append(BANDS[b.take(3)] if active else stream_bands)
        coarse.append(bool(b.take(1)) if active else default_coarse)
        masks.append(tuple(bool(b.take(1)) for _ in range(core_channels + decor)) if active and b.take(1) else None)
    nodt = bool(b.take(1))
    words, rows = [], []
    nt = [0, 0]
    flags = [0, 0]
    nbits = [0, 0]
    for o, active in enumerate(present):
        obj = []
        for p in range(points):
            dpoint = []
            for ch in range(core_channels + decor):
                wet = int(ch >= core_channels)
                kind = "WET" if wet else "DRY"
                q = coarse[o]
                nb = bands[o]
                n = levels(kind, q)
                before = b.pos
                sent = active and (masks[o] is None or masks[o][ch])
                explicit = sent and (p > 0 or not nodt)
                temporal = explicit and b.take(1)
                flags[wet] += bool(explicit)
                nt[wet] += bool(temporal)
                if not sent:
                    row = bytes([n // 2]) * nb
                elif temporal:
                    if p:
                        prior = obj[-1][ch]
                    else:
                        assert (
                            previous
                            and previous.present[o]
                            and previous.bands[o] == nb
                            and previous.coarse[o] == q
                        )
                        prior = previous.rows[o][-1][ch]
                    cb = book(kind, q, "DT")
                    row = bytes(v + symbol(b, cb) - (n - 1) for v in prior)
                else:
                    v = symbol(b, book(kind, q, "F0"))
                    line = [v]
                    cb = book(kind, q, "DF")
                    for _ in range(1, nb):
                        v = (v + symbol(b, cb)) % n
                        line.append(v)
                    row = bytes(line)
                assert max(row) < n
                nbits[wet] += b.pos - before
                dpoint.append(row)
                words.append(("0" if p else "") + frequency(kind, q, row))
            obj.append(tuple(dpoint))
        rows.append(tuple(obj))
    ctrl = (
        f"{decor:03b}"
        + "1" * decor
        + "1" * objects
        + f"{points:02b}"
        + "".join(f"{t:05b}{r - 1:06b}" for t, r in timing)
        + "".join(f"{BANDS.index(n):03b}{int(q)}0" for n, q in zip(bands, coarse))
        + "1"
    )
    return Parameters(
        decor,
        starts,
        ramps,
        present,
        tuple(bands),
        tuple(coarse),
        tuple(masks),
        tuple(rows),
        (tuple(nbits), tuple(flags), tuple(nt)),
        ctrl + "".join(words),
        b.text[start : b.pos],
    )


def split(raw, k, c, entry, core_channels=5):
    b = Bits(raw[:24])
    # TS103190-1:v1.4.1:4.3.3.2.2。仅片首取零，1020 后回到 1。
    counter = 1 + (k - 1) % 1020 if k else 0
    b.expect((2, 2), (10, counter), (1, bool(c.rate)))
    if c.rate:
        b.expect((3, 0))
    b.expect((1, 1), (4, 13), (1, entry))
    off = 3 * bool(c.rate)
    md = c.level or (1 if c.objects <= 15 else 3 if c.objects <= 17 else 7)
    b.pos = 25 + off
    b.expect((3, md))
    b.pos = 63 + off
    b.expect((1, c.lfe), (1, 0), (4, core_channels - 1), (1, 1))
    b.pos = 74 + off
    b.expect((4, min(c.objects - 1, 15)))
    if c.objects >= 16:
        b.expect((3, c.objects - 16), (1, 0))
    b.pos += 7
    prefix = b.text[: b.pos]
    b.expect((2, 2))
    sizes = []
    for _ in range(2):
        more, lo = b.take(1), b.take(10)
        high = 0
        if more:
            high = b.take(2)
            while b.take(1):
                high = (high + 1) * 4 + b.take(2)
        sizes.append(1024 * high + lo)
    toc = FILL.make_toc(prefix, sizes)
    assert raw.startswith(toc) and min(sizes) > 0 and sum(sizes) <= 8192
    a = len(toc)
    end = a + sum(sizes)
    assert end <= len(raw) and not any(raw[end:]) and (c.rate or end == len(raw))
    if c.rate:
        bps = c.rate * 1000
        assert len(raw) == 2 * (k + 1) * bps // 375 - 2 * k * bps // 375
        prefix = prefix[:12] + "0" + prefix[16:]
    return prefix, raw[a : a + sizes[0]], raw[a + sizes[0] : end], a


def parse(raw, fields, k, c, state, entry, *, core_channels=5):
    prefix, audio, pres, a = split(raw, k, c, entry, core_channels)
    assert pres == bytes.fromhex("7c0400")
    size = int.from_bytes(audio[:2], "big")
    end = 2 + size // 2
    assert not size % 2 and audio[end:] == bytes.fromhex("0020")
    start = 8 * (a + 2)
    b = Bits(audio[2:end])
    assert fields["b_some_signals_inactive"] == (start, 0) and fields["var_codec_mode"][1] == (
        c.mode == "aspx"
    )
    assert fields["b_dmx_timing"][1] == 1
    b.pos = fields["b_dmx_timing"][0] - start
    core = b.text[: b.pos]
    dmx = read_oamd(b, k, entry, core_channels, c.lfe, c.linked, state.get("dmx"))
    assert fields["b_oamd_extension_present"] == (start + b.pos, 0)
    b.expect((1, 0))
    params = parameters(b, c.objects, c.bands, "q" in c.options, state.get("params"), core_channels)
    begin = b.pos
    b.expect((4, 8), (c.objects, 0))
    dialogue = b.text[begin : b.pos]
    umx = read_oamd(b, k, entry, c.objects, c.lfe, c.linked, state.get("umx"))
    assert 0 <= len(b.text) - b.pos < 8 and not b.text[b.pos :].strip("0")
    state.update(dmx=dmx, umx=umx, params=params)
    return Frame(prefix, audio[end:], pres, core, dmx, params, dialogue, umx)


def explicit(oamd, entry, lfe):
    # 保留所有原有块的时间和持续采样数。只在已经稳定的省略帧重发同值。
    if oamd.blocks:
        b = Bits(b"")
        b.text = oamd.wire
        b.pos = 1
        if b.take(1):
            if b.take(1):
                b.take(5)
            elif b.take(1):
                b.take(1)
        assert b.take(3) == len(oamd.blocks)
        for _ in oamd.blocks:
            b.take(6)
            if b.take(2) == 3:
                b.expect((1, 0))
                b.take(11)
        head = b.text[: b.pos]
        blocks = oamd.blocks
    else:
        head = "1000100000000"
        blocks = ((0, 0, oamd.held),)
    body = []
    for o in range(len(oamd.held)):
        for j, (_, _, props) in enumerate(blocks):
            gain, pos = props[o]
            delta = not (entry and j == 0)
            g = (
                "1"
                if gain == 0
                else "0010"
                if gain == "-inf"
                else "000" + format((15 if gain > 0 else 14) - gain, "06b")
            )
            prop = "0" + ("0" if delta else "") + g
            if not lfe or o != 0:
                x, y, z = pos
                prop += ("000" if delta else "") + f"{x:06b}{y:06b}{int(z >= 0)}{abs(z):04b}11"
            body.append(prop + f"{0x1080:013b}")
    return replace(oamd, wire=head + "".join(body))


def absolute(frame, entry, lfe):
    return frame.with_parameters(
        explicit(frame.dmx, entry, lfe), frame.dry.absolute, explicit(frame.umx, entry, lfe)
    )


def read_stream(raw, entries, c, driver):
    fields = trace(driver, raw, entries, c)
    state, cold = {}, {}
    result = []
    entry_set = set(entries)
    for k, (packet, info) in enumerate(zip(raw, fields, strict=True)):
        entry = k in entry_set
        if entry:
            cold = {}
        f = parse(packet, info, k, c, state, entry)
        fresh = parse(packet, info, k, c, cold, entry)
        assert fresh == f, (c.key, k, "cold readback")
        result.append(f)
    return result
