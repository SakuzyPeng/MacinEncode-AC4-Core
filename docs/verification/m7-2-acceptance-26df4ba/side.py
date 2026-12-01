"""按 Part 2 读取两份 OAMD 与 dry 索引，用原帧核心和绝对属性构造对照。"""

from dataclasses import dataclass
from functools import lru_cache

from access import BANDS, FILL, ROOT, attachment_source, books, parse_arrays
from structure import Bits, split_frame


@lru_cache
def dry_books():
    # TS103190-2:v1.3.1:6.2.5.5 与伪代码 27。DT 的符号为码表序号减 100。
    arrays = parse_arrays(attachment_source(ROOT / "spec"))
    prefix = "AJOC_HCB_DRY_FINE_DT"
    words = [format(v, f"0{n}b") for n, v in
             zip(arrays[prefix + "_LEN"], arrays[prefix + "_CW"], strict=True)]
    return (*books(), (words, {word: i - 100 for i, word in enumerate(words)}))


def symbol(bits, table):
    for length in range(1, 33):
        word = bits.text[bits.pos : bits.pos + length]
        if len(word) == length and word in table:
            bits.pos += length
            return table[word]
    raise ValueError(f"dry 码字无效，载荷位 {bits.pos}")


@dataclass
class Dry:
    rows: tuple
    present: tuple
    sparse_masks: tuple
    bits: int
    time_rows: int
    returning_objects: int
    absolute: str


def read_dry(bits, case, entry, previous, k):
    # TS103190-2:v1.3.1:6.2.5、5.7.3.2。前帧缺席的对象没有时间差分前值。
    (f0, first), (df, freq), (dt, time) = dry_books()
    bits.expect((3, 0))
    present = tuple(bool(bits.take(1)) for _ in range(case.objects))
    bits.expect((2, 1), (5, 0), (6, 0))
    masks = []
    for active in present:
        mask = None
        if active:
            assert BANDS[bits.take(3)] == case.bands
            bits.expect((1, 0))
            if bits.take(1):
                mask = tuple(bool(bits.take(1)) for _ in range(5))
        masks.append(mask)
    no_dt = bool(bits.take(1))
    assert no_dt == (entry or not case.time)
    start = bits.pos
    zero = bytes([50]) * case.bands
    absolute_rows, matrices = [], []
    time_rows = returning = 0
    for o, (active, mask) in enumerate(zip(present, masks, strict=True)):
        prior = previous[o] if previous is not None else None
        if previous is not None and prior is None and active:
            returning += 1
        rows = []
        for ch in range(5):
            sent = active and (mask is None or mask[ch])
            temporal = sent and not no_dt and bits.take(1) == 1
            if not sent:
                row = zero
            elif temporal:
                if prior is None:
                    raise ValueError(f"帧 {k} 对象 {o} 行 {ch} 缺少时间差分前值")
                row = bytes(value + symbol(bits, time) for value in prior[ch])
                assert max(row) <= 100
                time_rows += 1
            else:
                values = [symbol(bits, first)]
                for _ in range(1, case.bands):
                    values.append((values[-1] + symbol(bits, freq)) % 101)
                row = bytes(values)
            absolute = f0[row[0]] + "".join(df[(b - a) % 101] for a, b in zip(row, row[1:]))
            if sent and not no_dt and prior is not None:
                dt_length = sum(len(dt[b - a + 100]) for a, b in zip(prior[ch], row, strict=True))
                assert temporal == (dt_length < len(absolute)), (k, o, ch)
            rows.append(row)
            absolute_rows.append(absolute)
        nonzero = tuple(row != zero for row in rows)
        zero_width = len(f0[50]) + (case.bands - 1) * len(df[0]) + int(not no_dt)
        saved = nonzero.count(False) * zero_width
        assert mask == (nonzero if active and case.sparse and saved > 5 else None)
        if k == 0 or previous is not None:
            was_silent = previous is not None and (prior is None or all(row == zero for row in prior))
            assert active == (not (case.absent and was_silent and not any(nonzero)))
        matrices.append(tuple(rows))
    control = ("000" + "1" * case.objects + "01" + "0" * 11
               + (f"{BANDS.index(case.bands):03b}" + "00") * case.objects + "1")
    return Dry(tuple(matrices), present, tuple(masks), bits.pos - start, time_rows, returning,
               control + "".join(absolute_rows))


def gain(bits):
    if bits.take(1):
        return 0
    bits.expect((1, 0))  # 缺省优先级
    if bits.take(1):
        bits.expect((1, 0))
        return "-inf"
    value = bits.take(6)
    return (15 if value <= 14 else 14) - value


@dataclass
class Oamd:
    blocks: tuple  # (帧内生效采样, 斜坡时长, 全部对象的属性)
    flags: tuple  # 与 blocks 同序，I 帧首块的复用标志缺省
    held: tuple
    last_frame: int
    settled: int
    wire: str


def read_oamd(bits, k, entry, count, lfe, reuse, previous):
    # TS103190-2:v1.3.1:6.2.8.2、6.2.8.3、6.2.8.5。读本子集的绝对位置、增益、trim 和复用。
    start = bits.pos
    bits.expect((1, 1))  # b_dmx_timing 或 b_umx_timing
    offset = 0
    if bits.take(1):
        if bits.take(1):
            offset = bits.take(5)
        elif not bits.take(1):
            offset = 16
        else:
            offset = 24 if bits.take(1) else 8
    num = bits.take(3)
    if not num:
        assert reuse and not entry and previous is not None
        assert 0 < k - previous.last_frame <= 5 and previous.settled <= k * 2048
        return Oamd((), (), previous.held, previous.last_frame, previous.settled, bits.text[start:bits.pos])
    timing = []
    for _ in range(num):
        sample = offset + bits.take(6) * 32
        code = bits.take(2)
        if code == 3:
            bits.expect((1, 0))
            ramp = bits.take(11)
        else:
            ramp = (0, 512, 1536)[code]
        assert not timing or timing[-1][0] < sample
        timing.append((sample, ramp))
    if entry:
        assert timing[0] == (0, 0)
    props, flags = [[] for _ in timing], [[] for _ in timing]
    for obj in range(count + int(lfe)):
        before = previous.held[obj] if previous else None
        dynamic = not lfe or obj != 0
        for block in range(num):
            delta = not (entry and block == 0)
            bits.expect((1, 0))  # 对象活动
            basic = bool(bits.take(1)) if delta else None
            level = before[0] if basic else gain(bits)
            render = bool(bits.take(1)) if dynamic and delta else None
            pos = None
            if dynamic:
                if render:
                    pos = before[1]
                else:
                    if delta:
                        bits.expect((2, 0))  # 不部分复用，写绝对位置
                    x, y = bits.take(6), bits.take(6)
                    sign = 1 if bits.take(1) else -1
                    pos = (x, y, sign * bits.take(4))
                    bits.expect((2, 3))  # 缺省区域与其他渲染属性
            else:
                assert level == 0
            bits.expect((13, 0x1080))  # 附加表仅关闭 trim
            if delta:
                assert basic == (reuse and before is not None and before[0] == level)
                if dynamic:
                    assert render == (reuse and before is not None and before[1] == pos)
            before = (level, pos)
            props[block].append(before)
            flags[block].append((basic, render))
    blocks = tuple((s, r, tuple(p)) for (s, r), p in zip(timing, props, strict=True))
    return Oamd(blocks, tuple(map(tuple, flags)), blocks[-1][2], k, k * 2048 + sum(timing[-1]),
                bits.text[start:bits.pos])


@dataclass
class Frame:
    prefix: str
    metadata: bytes
    presentation: bytes
    core: str
    dmx: Oamd
    dry: Dry
    dialogue: str
    umx: Oamd

    def absolute(self, template):
        # 仅替换侧信息。模板的 OAMD 总是逐帧更新，逐组显式写出。
        assert self.prefix == template.prefix
        for coded, explicit in ((self.dmx, template.dmx), (self.umx, template.umx)):
            assert explicit.blocks and coded.held == explicit.held
            if coded.blocks:
                assert coded.blocks == explicit.blocks
            else:
                assert explicit.blocks == ((0, 0, coded.held),)
        assert self.dialogue == template.dialogue
        return self.with_parameters(template.dmx, self.dry.absolute, template.umx)

    def with_parameters(self, dmx, dry_bits, umx):
        bits = self.core + dmx.wire + "0" + dry_bits + self.dialogue + umx.wire
        bits += "0" * (-len(bits) % 8)
        payload = int(bits, 2).to_bytes(len(bits) // 8, "big")
        audio = (len(payload) << 1).to_bytes(2, "big") + payload + self.metadata
        sizes = [len(audio), len(self.presentation)]
        assert sum(sizes) <= 8192, sizes
        return FILL.make_toc(self.prefix, sizes) + audio + self.presentation


def read_frame(raw, fields, k, case, state, entry):
    prefix, (audio, pres), fill, flag = split_frame(raw, k, bool(case.kbps))
    assert flag == entry and pres == bytes.fromhex("7c0400")
    size = int.from_bytes(audio[:2], "big")
    assert not size % 2
    end = 2 + size // 2
    assert audio[end:] == bytes.fromhex("0020")
    bits = Bits(audio[2:end])
    start = (len(raw) - len(audio) - len(pres) - fill + 2) * 8
    assert fields["b_some_signals_inactive"] == (start, 0)
    assert fields["var_codec_mode"][1] == (case.mode == "aspx")
    dmx_start, timing = fields["b_dmx_timing"]
    assert timing == 1 and dmx_start > start
    bits.pos = dmx_start - start
    core = bits.text[:bits.pos]
    dmx = read_oamd(bits, k, entry, 5, case.lfe, case.reuse, state.get("dmx"))
    assert fields["b_oamd_extension_present"] == (start + bits.pos, 0)
    bits.expect((1, 0))
    dry = read_dry(bits, case, entry, state.get("dry"), k)
    begin = bits.pos
    bits.expect((4, 0b1000), (case.objects, 0))
    dialogue = bits.text[begin:bits.pos]
    umx = read_oamd(bits, k, entry, case.objects, case.lfe, case.reuse, state.get("umx"))
    assert len(bits.text) - bits.pos < 8 and not bits.text[bits.pos:].strip("0")
    state.update(dmx=dmx, umx=umx,
                 dry=tuple(row if active else None for row, active in zip(dry.rows, dry.present, strict=True)))
    return Frame(prefix, audio[end:], pres, core, dmx, dry, dialogue, umx)
