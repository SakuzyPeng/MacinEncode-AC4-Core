#!/usr/bin/env python3
"""复跑 ADR-0007 的 A-JOC Huffman 独立原型。

只按 TS 103 190-2 V1.3.1 的 6.2.5.5、伪代码 16、伪代码 27 和附件 ts_103190_tables_part2.c 编写，
不读 Rust 代码，也不用 tools/gen_spec_tables.py 的输出。附件按 spec/MANIFEST.json 的字节数和 SHA-256 核对。

对每种矩阵与量化方式按固定公式构造 7 个用例，写出 ajoc_huff_data 的位串：隐式频率差分（b_dfonly）不写 diff_type，
显式频率差分写 0，择优时取总码长较短者，码长相同时取频率差分。打印各用例的差分方式（F 为频率、T 为时间）和位长，
以及全部 "标签-用例:位串\\n" 依次相接后的 SHA-256。结果应与 crates/macinencode-ac4-core/src/ajoc.rs 的
EXPECTED、EXPECTED_SHA256 相同。另用细量化参考检查粗量化可表示的时间差和整组回退。

ADR-0012 M7-1 另按 6.2.5.2、6.2.5.3 与表 78 写出 ajoc(5, N) 的整段位串：表 78 的八种参数带数、稀疏矩阵掩码
（省略零行节省的位数多于 5 个存在标志时才用）和对象缺席。各用例的 dry 索引按固定公式构造，打印位长和
"标签:位串\\n" 依次相接后的 SHA-256，应与 crates/macinencode-ac4-core/src/frame.rs 的 AJOC_SYNTAX_SHA256 相同。

ADR-0012 M7-2 另把五组 dry 索引按给定前值写成依赖帧的 ajoc(5, N)：ajoc_b_nodt = 0，每个写出的行带 diff_type，
上一帧存在的对象逐行取频率差分与时间差分中较短者，上一帧缺席的对象只用频率差分。前值按伪代码 16 取解码端上一帧的
索引，稀疏矩阵省略的行为中点 50。打印位长和 SHA-256，应与 frame.rs 依赖帧用例的位长和 SHA-256 相同。

ADR-0013 M8-1 另用粗量化 dry 写 ajoc(5, N)：ajoc_quant_select = 1，索引取 51 级，中点为 25，码本取 DRY_COARSE。
七个用例含 I 帧和依赖帧，打印位长和 SHA-256；同一组级按细量化索引 2q 写出的位串另打印位长和 SHA-256。两组都应与
frame.rs 粗量化用例的位长和 SHA-256 相同。表 29 第 q 级与表 30 第 2q 级的反量化值相同，两种写法在解码端应得到
相同的矩阵。--coarse-vectors 按 --dependent-vectors 的字段导出粗量化的前帧与本帧位串，另以 fine_ 前缀导出同级的
细量化写法，供本地实解对照。I 帧用例的前帧取本帧的各行，全部对象存在。

ADR-0014 M8-2 另写每帧两个数据点的 ajoc(5, N)：ajoc_num_dpoints = 2，两个数据点各写 ajoc_start_pos 和
ajoc_ramp_len_minus1 = 0；各对象的带数、量化方式和稀疏掩码只写一次，两个数据点共用。数据按对象、数据点、核心声道的
顺序写出（6.2.5.3）。b_dfonly 只用于第 0 个数据点，第二个数据点的每行都写 diff_type：I 帧（ajoc_b_nodt = 1）按
ADR-0007 第 3 条的保守读法只用频率差分；依赖帧按伪代码 16，以同一帧第一个数据点的同一行为前值取较短者。稀疏矩阵只省略
两个数据点都为零的行，节省的位数按两个数据点的码字合计。九个用例打印位长和 SHA-256，应与 frame.rs 两数据点用例的
位长和 SHA-256 相同。--two-point-vectors 按 --dependent-vectors 的字段导出，另给出第二个数据点的起始时隙与各行；
I 帧用例另以 iframe_time 导出按 6.2.5.3 字面读法、第二个数据点也取较短差分的写法，供本地实解核对 ADR-0007 的分歧。

ADR-0015 M8-3 另写带去相关器的 ajoc(5, N)：ajoc_num_decorr 为 K，K 个 ajoc_decorr_enable 都写 1（6.2.5.2）。稀疏矩阵的
对象在 5 个 ajoc_mix_mtx_dry_present 之后写 K 个 ajoc_mix_mtx_wet_present；省略零行节省的位数按 dry 与 wet 的零行合计，
多于 5 + K 个存在标志时才用。数据按对象、数据点排列，每个数据点先写 5 路 dry，再写 K 行 wet（6.2.5.3）；wet 与 dry 共用
带数和 ajoc_quant_select，码本取 WET，细量化 41 级、中点 20，粗量化 21 级、中点 10。差分规则与 dry 相同：wet 的时间差分
前值是解码端上一帧最后一个数据点的 mtx_wet_q_prev，第二个数据点以同一帧第一个数据点为前值（伪代码 16）。依赖帧没有
wet 前值时 wet 行只写 diff_type = 0 的频率差分。十四个用例打印位长和 SHA-256，应与 frame.rs wet 用例的位长和 SHA-256
相同。--wet-vectors 按 --two-point-vectors 的字段导出，另给出去相关器个数、各数据点的 wet 行与 wet 前值。

ADR-0016 M8-4 另写逐对象带数不同的 ajoc(5, N)：各行按流的带数 nb 给出，原型逐个存在对象在表 78 不多于 nb 的带数中，
找出两个数据点各行展开到 64 个 QMF 子带后都不变的带数 k（表 28，sb_to_pb），把该对象换成 k 带各写一遍整段 ajoc()，
取位长最短者，等长取较少的带数；各对象的 ajoc_num_bands_code 随之不同（6.2.5.2）。依赖帧的前值按上一帧该对象写出的
带数给出，只有本帧所选带数与之相同时才与时间差分比较码长，否则写 diff_type = 0 的频率差分。表 28 不在附件 C 文件中，
从按 MANIFEST 核对过的 Part 2 正文第 82 页读出，需要 pypdf。九个用例打印各对象所选的带数、位长和 SHA-256，应与 frame.rs
约简用例的位长和 SHA-256 相同。--reduced-vectors 按 --two-point-vectors 的字段导出：rows、second、prior 按流的带数
给出，object_bands 与 prior_bands 为本帧和前帧各对象写出的带数，prime 为按 prior_bands 写出的前帧 I 帧，prime_absolute
与 absolute 为按流的带数、全部对象存在且只用频率差分的对照。

用法：

    python3 tools/check_ajoc_huffman.py [--spec-dir DIR] [--dependent-vectors LOCAL.json] [--coarse-vectors LOCAL.json]
        [--two-point-vectors LOCAL.json] [--wet-vectors LOCAL.json] [--reduced-vectors LOCAL.json]
"""

from __future__ import annotations

import argparse
import hashlib
import io
import json
import re
import sys
import zipfile
from pathlib import Path

SPEC_ID = "TS103190-2:v1.3.1"
ATTACHMENT_ID = "TS103190-2:v1.3.1:attachment"
C_FILE = "ts_103190_tables_part2.c"
TABLE_28_PAGE = 82
QMF_SUBBANDS = 64

# 伪代码 16 的量化等级数（`TS103190-2:v1.3.1:5.7.3.2`），依 Rust 测试的顺序排列。
LEVELS = {("DRY", "COARSE"): 51, ("DRY", "FINE"): 101, ("WET", "COARSE"): 21, ("WET", "FINE"): 41}


def verified(spec_dir: Path, document: str) -> bytes:
    manifest = json.loads((spec_dir / "MANIFEST.json").read_text(encoding="utf-8"))
    entry = next(d for d in manifest["documents"] if d["id"] == document)
    data = (spec_dir / entry["file"]).read_bytes()
    if len(data) != entry["bytes"] or hashlib.sha256(data).hexdigest() != entry["sha256"]:
        sys.exit(f"{entry['file']} does not match MANIFEST")
    return data


def attachment_source(spec_dir: Path) -> str:
    with zipfile.ZipFile(io.BytesIO(verified(spec_dir, ATTACHMENT_ID))) as archive:
        return archive.read(C_FILE).decode("ascii")


def subband_bands(spec_dir: Path, band_counts: list[int]) -> dict[int, list[int]]:
    """Part 2 正文的表 28：各参数带数下 64 个 QMF 子带所属的参数带（5.7.3.1）。附件 C 文件没有这张表。"""
    try:
        import pypdf
    except ImportError:
        sys.exit("pypdf is required for table 28: python3 -m pip install pypdf")
    page = pypdf.PdfReader(io.BytesIO(verified(spec_dir, SPEC_ID))).pages[TABLE_28_PAGE - 1].extract_text()
    caption = "Table 28: A-JOC parameter band to QMF subband mapping"
    if caption not in page or "5.7.3.2 Differential decoding" not in page:
        sys.exit(f"table 28 is not on page {TABLE_28_PAGE}")
    lines = page[page.index(caption):page.index("5.7.3.2 Differential decoding")].splitlines()
    # 表头列出各列的 ajoc_num_bands，其后每行是一个子带或子带区间，再依次是各列的参数带。
    header = next(i for i, line in enumerate(lines) if [int(v) for v in line.split() if v.isdigit()] == band_counts)
    columns: dict[int, list[int]] = {count: [] for count in band_counts}
    for line in lines[header + 1:]:
        tokens = re.sub(r"\s*-\s*", "-", line.strip()).split()
        if not tokens:
            continue
        first, _, last = tokens[0].partition("-")
        span = int(last or first) - int(first) + 1
        if int(first) != len(columns[band_counts[0]]) or span < 1 or len(tokens) != 1 + len(band_counts):
            sys.exit(f"unexpected table 28 row {line!r}")
        for count, band in zip(band_counts, tokens[1:]):
            columns[count] += [int(band)] * span
    for count, column in columns.items():
        # 每个参数带是若干相邻子带：从参数带 0 起逐子带不变或加 1，止于参数带 count − 1。
        if len(column) != QMF_SUBBANDS or column[0] != 0 or column[-1] != count - 1 or any(
                b - a not in (0, 1) for a, b in zip(column, column[1:])):
            sys.exit(f"table 28 column {count} does not split {QMF_SUBBANDS} subbands into {count} bands")
    return columns


def parse_arrays(source: str) -> dict[str, list[int]]:
    source = re.sub(r"/\*.*?\*/", " ", source, flags=re.S)
    source = re.sub(r"//[^\n]*", " ", source)
    return {
        name: [int(item, 0) for item in body.split(",") if item.strip()]
        for name, body in re.findall(r"(\w+)\s*\[\s*\d+\s*\]\s*=\s*\{([^{}]*)\}", source)
    }


def main() -> None:
    root = Path(__file__).resolve().parent.parent
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--spec-dir", type=Path, default=root / "spec")
    parser.add_argument("--dependent-vectors", type=Path, help="为本地实解导出依赖帧位串、前置帧及绝对对照")
    parser.add_argument("--coarse-vectors", type=Path, help="为本地实解导出粗量化位串及同级的细量化对照")
    parser.add_argument("--two-point-vectors", type=Path, help="为本地实解导出两数据点位串、前置帧及绝对对照")
    parser.add_argument("--wet-vectors", type=Path, help="为本地实解导出带 wet 行的位串、前置帧及绝对对照")
    parser.add_argument("--reduced-vectors", type=Path, help="为本地实解导出逐对象带数的位串、前置帧及绝对对照")
    args = parser.parse_args()
    arrays = parse_arrays(attachment_source(args.spec_dir))

    def book(kind: str, quant: str, hcb: str) -> list[tuple[int, int]]:
        # get_ajoc_hcb() 按 AJOC_HCB_<data_type>_<quant_mode>_<hcb_type> 取码本（伪代码 27）。
        name = f"AJOC_HCB_{kind}_{quant}_{hcb}"
        return list(zip(arrays[f"{name}_LEN"], arrays[f"{name}_CW"]))

    def word(entry: tuple[int, int]) -> str:
        length, code = entry
        return format(code, f"0{length}b")

    def frequency_bits(kind: str, quant: str, values: list[int]) -> str:
        n = LEVELS[(kind, quant)]
        f0, df = book(kind, quant, "F0"), book(kind, quant, "DF")
        # 伪代码 16 的逆：首带为索引本身，其后为 (q[pb] − q[pb − 1]) mod nquant。
        return word(f0[values[0]]) + "".join(word(df[(b - a) % n]) for a, b in zip(values, values[1:]))

    def time_bits(kind: str, quant: str, values: list[int], reference: list[int]) -> str | None:
        n = LEVELS[(kind, quant)]
        dt = book(kind, quant, "DT")
        # huff_decode_diff() 返回序号减 cb_off，DT 码本的 cb_off 为 nquant − 1（表 A.5、A.6、A.11、A.12）。
        indices = [v - r + n - 1 for v, r in zip(values, reference)]
        if any(index < 0 or index >= len(dt) for index in indices):
            return None
        return "".join(word(dt[index]) for index in indices)

    def encode(kind, quant, values, mode, reference):
        f = frequency_bits(kind, quant, values)
        if mode == "implicit":
            return "F", f
        if mode == "frequency":
            return "F", "0" + f
        t = time_bits(kind, quant, values, reference)
        return ("T", "1" + t) if t is not None and len(t) < len(f) else ("F", "0" + f)

    def ramp(bands: int, step: int, start: int, n: int) -> list[int]:
        return [(start + step * i) % n for i in range(bands)]

    lines = []
    for kind, quant in LEVELS:
        n = LEVELS[(kind, quant)]
        top = n - 1
        near = ramp(15, 5, 1, n)
        far = ramp(9, 11, 2, n)
        extremes = ramp(23, 13, 5, n)
        extremes[0], extremes[1] = 0, top
        extremes_reference = list(extremes)
        extremes_reference[0], extremes_reference[1] = top, 0
        # 单带码长相同的用例：取字典序最小的 (值, 参考)，两者不同。
        f0, dt = book(kind, quant, "F0"), book(kind, quant, "DT")
        tie = next((a, b) for a in range(n) for b in range(n) if a != b and f0[a][0] == dt[a - b + top][0])
        cases = [
            ("implicit", ramp(23, 7, 3, n), "implicit", None),
            ("explicit", [top], "frequency", None),
            ("wrap", [top, 0, top], "implicit", None),
            ("near", near, "cheaper", [min(max(v + i % 3 - 1, 0), top) for i, v in enumerate(near)]),
            ("far", far, "cheaper", [top - v for v in far]),
            ("extremes", extremes, "cheaper", extremes_reference),
            ("tie", [tie[0]], "cheaper", [tie[1]]),
        ]
        for name, values, mode, reference in cases:
            chosen, bits = encode(kind, quant, values, mode, reference)
            label = f"{kind}-{quant}-{name}"
            note = f"  tie {tie}" if name == "tie" else ""
            print(f"{label:22} {chosen} {len(bits):4}{note}")
            lines.append(f"{label}:{bits}\n")
    print("sha256", hashlib.sha256("".join(lines).encode()).hexdigest())
    for kind in ("DRY", "WET"):
        top = LEVELS[(kind, "COARSE")] - 1
        near = encode(kind, "COARSE", [top], "cheaper", [top + 1])
        values = [top, 0, top]
        far = encode(kind, "COARSE", values, "cheaper", [top, top + 1, top])
        if near != ("T", "1100") or far != encode(kind, "COARSE", values, "frequency", None):
            sys.exit(f"{kind}: fine-to-coarse differential mismatch")
        print(f"{kind} fine-to-coarse: {near[1]}, out-of-range delta uses frequency")

    # ajoc(5, N)：ajoc_ctrl_info() 与 ajoc_data()，一个数据点从时隙 0 一步切换。缺省没有去相关器、用细量化 dry。
    band_counts = [23, 15, 12, 9, 7, 5, 3, 1]  # 表 78，下标即 ajoc_num_bands_code
    zero = 50  # 细量化 dry 的中点 (nquant − 1) / 2，伪代码 16

    def row(o: int, c: int, nb: int, n: int = 101) -> list[int]:
        return [(13 * o + 31 * c + 7 * b + 5) % n for b in range(nb)]

    def ajoc_bits(rows: list[list[list[int]]], nb: int | list[int], sparse: bool, absent: list[bool],
                  previous: list | None = None, quant: str = "FINE", second: tuple | None = None,
                  iframe_time: bool = False, wet: list | None = None, wet_previous: list | None = None,
                  previous_bands: list[int] | None = None) -> str:
        # previous 为 None 时 ajoc_b_nodt = 1，只用 b_dfonly 的频率差分。否则是依赖帧（ADR-0012 M7-2）：ajoc_b_nodt = 0，
        # b_dfonly 为假，每个写出的行都带 diff_type（6.2.5.3、6.2.5.5）。previous[o] 是解码端上一帧按伪代码 16 还原的
        # 索引，稀疏矩阵省略的行为中点 (nquant − 1) / 2；上一帧存在的对象逐行取频率差分与时间差分中较短者，等长取频率差分。
        # previous[o] 为 None 表示该对象上一帧缺席，没有可用前值，只写 diff_type = 0 的频率差分。
        # quant 为所有对象共用的量化方式，rows 与 previous 都是该方式下的索引（ADR-0013 M8-1）。
        # second 为 (起始时隙, 各对象的行) 时写第二个数据点（ADR-0014 M8-2），第一个数据点仍从时隙 0 起。第二个数据点的
        # 每行都写 diff_type：伪代码 16 在每个数据点之后更新 mtx_dry_q_prev，所以前值是同一帧第一个数据点的同一行。
        # I 帧只写 diff_type = 0 的频率差分；iframe_time 为真时改按 6.2.5.3 的字面读法也取较短者，只用于实解对照。
        # wet 为 None 时 ajoc_num_decorr = 0。否则 wet[dp][o] 是第 dp 个数据点第 o 个对象的 K 行 wet 索引（ADR-0015 M8-3），
        # 数据点个数与 dry 相同。wet_previous[o] 是解码端上一帧还原的 K 行 wet 索引，None 表示该对象没有前值；依赖帧的
        # wet_previous 为 None 时全部 wet 行都没有前值。
        # nb 为列表时是各对象的带数，各对象的行按自己的带数给出（ADR-0016 M8-4）。previous_bands 为 None 时前值与本帧
        # 同一布局；否则 previous[o] 按 previous_bands[o] 带给出，只有与本帧该对象的带数相同时才可做时间差分。
        bands = nb if isinstance(nb, list) else [nb] * len(rows)
        assert len(bands) == len(rows) and all(k in band_counts for k in bands)
        middle = (LEVELS[("DRY", quant)] - 1) // 2
        wet_middle = (LEVELS[("WET", quant)] - 1) // 2
        points = [rows] if second is None else [rows, second[1]]
        starts = [0] if second is None else [0, second[0]]
        wet_points = [] if wet is None else wet
        decorr = 0 if wet is None else len(wet[0][0])
        assert all(len(point) == len(rows) for point in points), "各数据点的对象数相同"
        assert starts == sorted(set(starts)) and starts[-1] < 32, "起始时隙递增且不超过 31"
        assert wet is None or (len(wet) == len(points) and 1 <= decorr <= 7), "wet 与 dry 同数据点，至多 7 个去相关器"
        assert all(len(point) == len(rows) and all(len(o) == decorr for o in point) for point in wet_points)

        def coded(kind: str, values: list[int], dp: int, earlier: list[int] | None, first: list[int]) -> str:
            if dp == 0:
                if previous is None:
                    return frequency_bits(kind, quant, values)
                if earlier is None:
                    return "0" + frequency_bits(kind, quant, values)
                return encode(kind, quant, values, "cheaper", earlier)[1]
            if previous is None and not iframe_time:
                return "0" + frequency_bits(kind, quant, values)
            return encode(kind, quant, values, "cheaper", first)[1]

        # words[dp][o] = (5 路 dry 的码字, K 行 wet 的码字)。
        words = []
        for dp, point in enumerate(points):
            point_words = []
            for o, obj in enumerate(point):
                same_layout = previous_bands is None or previous_bands[o] == bands[o]
                dry_earlier = None if previous is None or previous[o] is None or not same_layout else previous[o]
                wet_earlier = (None if wet_previous is None or wet_previous[o] is None or not same_layout
                               else wet_previous[o])
                dry_words = [coded("DRY", r, dp, dry_earlier and dry_earlier[c], rows[o][c])
                             for c, r in enumerate(obj)]
                wet_words = [coded("WET", r, dp, wet_earlier and wet_earlier[d], wet_points[0][o][d])
                             for d, r in enumerate(wet_points[dp][o])] if wet is not None else []
                point_words.append((dry_words, wet_words))
            words.append(point_words)
        plan = []
        for o in range(len(rows)):
            # 稀疏掩码由各数据点共用：只有每个数据点都为零的行可以省略。
            zeros = [all(all(v == middle for v in point[o][c]) for point in points) for c in range(5)]
            wet_zeros = [all(all(v == wet_middle for v in point[o][d]) for point in wet_points)
                         for d in range(decorr)]
            if absent[o]:
                assert all(zeros) and all(wet_zeros), "缺席对象须全为零行"
                plan.append("absent")
                continue
            saved = sum(len(point[o][0][c]) for point in words for c in range(5) if zeros[c])
            saved += sum(len(point[o][1][d]) for point in words for d in range(decorr) if wet_zeros[d])
            plan.append(([not z for z in zeros], [not z for z in wet_zeros]) if sparse and saved > 5 + decorr
                        else None)
        bits = format(decorr, "03b")  # ajoc_num_decorr
        bits += "1" * decorr  # ajoc_decorr_enable
        bits += "".join("0" if p == "absent" else "1" for p in plan)  # ajoc_object_present
        bits += format(len(points), "02b")  # ajoc_num_dpoints
        for start in starts:
            bits += format(start, "05b") + "000000"  # ajoc_start_pos、ajoc_ramp_len_minus1
        for o, p in enumerate(plan):
            if p == "absent":
                continue
            quant_select = "1" if quant == "COARSE" else "0"
            code = band_counts.index(bands[o])
            bits += format(code, "03b") + quant_select + ("1" if p else "0")  # 带数码、ajoc_quant_select、ajoc_sparse_select
            if p:
                bits += "".join("1" if present else "0" for present in p[0])  # ajoc_mix_mtx_dry_present
                bits += "".join("1" if present else "0" for present in p[1])  # ajoc_mix_mtx_wet_present
        bits += "1" if previous is None else "0"  # ajoc_b_nodt
        for o, p in enumerate(plan):
            if p == "absent":
                continue
            for point in words:
                dry_words, wet_words = point[o]
                bits += "".join(w for c, w in enumerate(dry_words) if p is None or p[0][c])
                bits += "".join(w for d, w in enumerate(wet_words) if p is None or p[1][d])
        return bits

    def objects(nb: int, count: int, zero_rows: dict[int, list[int]], n: int = 101) -> list[list[list[int]]]:
        middle = (n - 1) // 2
        return [[[middle] * nb if c in zero_rows.get(o, []) else row(o, c, nb, n) for c in range(5)]
                for o in range(count)]

    cases = [(f"bands-{nb}", objects(nb, 2, {}), nb, False, [False, False]) for nb in band_counts]
    cases += [
        ("sparse-23", objects(23, 3, {0: [1, 2, 3, 4], 1: [2]}), 23, True, [False] * 3),
        ("sparse-5", objects(5, 2, {0: [4], 1: [3, 4]}), 5, True, [False] * 2),
        ("sparse-1", objects(1, 2, {0: [0, 1, 2, 3, 4]}), 1, True, [False] * 2),
        ("dense-23", objects(23, 2, {0: [1, 2, 3, 4]}), 23, False, [False] * 2),
        ("absent-7", objects(7, 3, {1: [0, 1, 2, 3, 4], 2: [0, 1, 2, 3, 4]}), 7, True, [False, True, False]),
    ]
    syntax = []
    for label, rows, nb, sparse, absent in cases:
        bits = ajoc_bits(rows, nb, sparse, absent)
        print(f"ajoc {label:10} {len(bits):5}")
        syntax.append(f"{label}:{bits}\n")
    print("ajoc sha256", hashlib.sha256("".join(syntax).encode()).hexdigest())

    # ADR-0012 M7-2 的依赖帧：同一组 dry 索引按前值写成 ajoc_b_nodt = 0 的 ajoc(5, N)。前值由 near（逐带偏 −1、0、+1）、
    # far（偏 50）、与本帧相同的行、中点 50 的行和缺席对象（None）组成。
    def near(o: int, c: int, nb: int) -> list[int]:
        return [(v + (o + c + b) % 3 - 1) % 101 for b, v in enumerate(row(o, c, nb))]

    def far(o: int, c: int, nb: int) -> list[int]:
        return [(v + 50) % 101 for v in row(o, c, nb)]

    every = [0, 1, 2, 3, 4]
    dependent_cases = [
        ("dt-23", objects(23, 2, {}), 23, False, [False] * 2,
         [[near(0, c, 23) for c in range(5)], [far(1, c, 23) for c in range(5)]]),
        ("dt-sparse-7", objects(7, 3, {0: [1, 2, 3, 4], 1: [2]}), 7, True, [False] * 3,
         [[near(0, 0, 7)] + [[zero] * 7] * 4,
          [near(1, 0, 7), near(1, 1, 7), far(1, 2, 7), [zero] * 7, near(1, 4, 7)],
          None]),
        ("dt-absent-5", objects(5, 3, {1: every}), 5, True, [False, True, False],
         [[near(0, c, 5) for c in range(5)], [near(1, c, 5) for c in range(5)],
          [far(2, c, 5) for c in range(5)]]),
        ("dt-1", objects(1, 2, {}), 1, False, [False] * 2,
         [[row(0, c, 1) for c in range(5)], [near(1, c, 1) for c in range(5)]]),
        ("dt-sparse-1", objects(1, 3, {0: [1, 2, 3, 4], 1: [2, 3], 2: [2, 3, 4]}), 1,
         True, [False] * 3, [[row(0, c, 1) for c in range(5)], None, None]),
    ]
    dependent = []
    vectors = []
    for label, rows, nb, sparse, absent, previous in dependent_cases:
        bits = ajoc_bits(rows, nb, sparse, absent, previous)
        print(f"ajoc {label:11} {len(bits):5}")
        dependent.append(f"{label}:{bits}\n")
        if args.dependent_vectors:
            # 本帧缺席的对象不引用前值，给它安排全零前帧以满足 ADR-0012 的静音条件。
            zero_matrix = [[zero] * nb for _ in range(5)]
            prior = [zero_matrix if p is None or off else p for p, off in zip(previous, absent, strict=True)]
            all_present = [False] * len(rows)
            vectors.append(dict(name=label, bands=nb, rows=rows, sparse=sparse, absent=absent,
                                prior=prior, prior_absent=[p is None for p in previous],
                                prime=ajoc_bits(prior, nb, False, [p is None for p in previous]),
                                prime_absolute=ajoc_bits(prior, nb, False, all_present),
                                current=bits, absolute=ajoc_bits(rows, nb, False, all_present)))
    print("dependent ajoc sha256", hashlib.sha256("".join(dependent).encode()).hexdigest())
    if args.dependent_vectors:
        args.dependent_vectors.write_text(json.dumps(vectors), encoding="utf-8")

    # ADR-0013 M8-1 的粗量化：索引按 51 级构造，零行为中点 25。依赖帧的前值同为粗量化索引：near 逐带偏 −1、0、+1，
    # far 偏 25；None 表示上一帧缺席。
    coarse_n = LEVELS[("DRY", "COARSE")]
    coarse_zero = (coarse_n - 1) // 2

    def coarse_near(o: int, c: int, nb: int) -> list[int]:
        return [(v + (o + c + b) % 3 - 1) % coarse_n for b, v in enumerate(row(o, c, nb, coarse_n))]

    def coarse_far(o: int, c: int, nb: int) -> list[int]:
        return [(v + 25) % coarse_n for v in row(o, c, nb, coarse_n)]

    coarse_cases = [
        ("coarse-23", objects(23, 2, {}, coarse_n), 23, False, [False] * 2, None),
        ("coarse-7", objects(7, 2, {}, coarse_n), 7, False, [False] * 2, None),
        ("coarse-1", objects(1, 2, {}, coarse_n), 1, False, [False] * 2, None),
        ("coarse-sparse-23", objects(23, 3, {0: [1, 2, 3, 4], 1: [2]}, coarse_n), 23, True, [False] * 3, None),
        ("coarse-absent-5", objects(5, 3, {1: every}, coarse_n), 5, True, [False, True, False], None),
        ("coarse-dt-23", objects(23, 2, {}, coarse_n), 23, False, [False] * 2,
         [[coarse_near(0, c, 23) for c in range(5)], [coarse_far(1, c, 23) for c in range(5)]]),
        ("coarse-dt-sparse-7", objects(7, 3, {0: [1, 2, 3, 4], 1: [2]}, coarse_n), 7, True, [False] * 3,
         [[coarse_near(0, 0, 7)] + [[coarse_zero] * 7] * 4,
          [coarse_near(1, 0, 7), coarse_near(1, 1, 7), coarse_far(1, 2, 7), [coarse_zero] * 7,
           coarse_near(1, 4, 7)],
          None]),
    ]
    def doubled(matrices):
        return [None if m is None else [[2 * v for v in r] for r in m] for m in matrices]

    coarse = []
    as_fine = []
    coarse_vectors = []
    for label, rows, nb, sparse, absent, previous in coarse_cases:
        bits = ajoc_bits(rows, nb, sparse, absent, previous, "COARSE")
        # 同一组级的细量化写法：索引 2q，前值同样换算，稀疏与缺席的判断不变。
        fine_previous = None if previous is None else doubled(previous)
        fine = ajoc_bits(doubled(rows), nb, sparse, absent, fine_previous, "FINE")
        print(f"ajoc {label:18} {len(bits):5} as fine {len(fine):5}")
        coarse.append(f"{label}:{bits}\n")
        as_fine.append(f"{label}:{fine}\n")
        # 字段同 --dependent-vectors。前帧中上一帧缺席或本帧缺席的对象取全零，满足 ADR-0012 的静音条件。
        zero_matrix = [[coarse_zero] * nb for _ in range(5)]
        if previous is None:
            prior, prior_absent = rows, [False] * len(rows)
        else:
            prior = [zero_matrix if p is None or off else p for p, off in zip(previous, absent, strict=True)]
            prior_absent = [p is None for p in previous]
        all_present = [False] * len(rows)
        vector = dict(name=label, bands=nb, sparse=sparse, absent=absent, prior_absent=prior_absent,
                      time=previous is not None)
        for prefix, quant, scale in (("", "COARSE", lambda m: m), ("fine_", "FINE", doubled)):
            vector |= {
                f"{prefix}rows": scale(rows),
                f"{prefix}prior": scale(prior),
                f"{prefix}prime": ajoc_bits(scale(prior), nb, False, prior_absent, None, quant),
                f"{prefix}prime_absolute": ajoc_bits(scale(prior), nb, False, all_present, None, quant),
                f"{prefix}current": ajoc_bits(scale(rows), nb, sparse, absent,
                                              None if previous is None else scale(previous), quant),
                f"{prefix}absolute": ajoc_bits(scale(rows), nb, False, all_present, None, quant),
            }
        assert (vector["current"], vector["fine_current"]) == (bits, fine)
        coarse_vectors.append(vector)
    print("coarse ajoc sha256", hashlib.sha256("".join(coarse).encode()).hexdigest())
    print("coarse-as-fine ajoc sha256", hashlib.sha256("".join(as_fine).encode()).hexdigest())
    if args.coarse_vectors:
        args.coarse_vectors.write_text(json.dumps(coarse_vectors), encoding="utf-8")

    # ADR-0014 M8-2 的两个数据点。第二个数据点的行由 near、far 和零行组成：对象 0 的第 1 路只在第二个数据点非零，
    # 对象 1 的第 3 路只在第二个数据点为零，两者都不能省略。
    z7 = [zero] * 7
    second_sparse_7 = [
        [near(0, 0, 7), near(0, 1, 7), z7, z7, z7],
        [near(1, 0, 7), near(1, 1, 7), z7, z7, near(1, 4, 7)],
        [near(2, c, 7) for c in range(5)],
    ]
    sparse_previous_7 = [[near(0, 0, 7)] + [z7] * 4,
                         [near(1, 0, 7), near(1, 1, 7), far(1, 2, 7), z7, near(1, 4, 7)],
                         None]
    two_cases = [
        ("two-23", objects(23, 2, {}), 23, False, [False] * 2, None, "FINE",
         (16, [[near(o, c, 23) for c in range(5)] for o in range(2)])),
        ("two-sparse-7", objects(7, 3, {0: [1, 2, 3, 4], 1: [2]}), 7, True, [False] * 3, None, "FINE",
         (16, second_sparse_7)),
        ("two-absent-5", objects(5, 3, {1: every}), 5, True, [False, True, False], None, "FINE",
         (16, [[near(0, c, 5) for c in range(5)], [[zero] * 5] * 5, [far(2, c, 5) for c in range(5)]])),
        ("two-dt-23", objects(23, 2, {}), 23, False, [False] * 2,
         [[near(0, c, 23) for c in range(5)], [far(1, c, 23) for c in range(5)]], "FINE",
         (16, [[near(o, c, 23) for c in range(5)] for o in range(2)])),
        ("two-dt-sparse-7", objects(7, 3, {0: [1, 2, 3, 4], 1: [2]}), 7, True, [False] * 3,
         sparse_previous_7, "FINE", (16, second_sparse_7)),
        ("two-same-dt-7", objects(7, 2, {}), 7, False, [False] * 2, objects(7, 2, {}), "FINE",
         (16, objects(7, 2, {}))),
        ("two-coarse-dt-7", objects(7, 2, {}, coarse_n), 7, False, [False] * 2,
         [[coarse_near(0, c, 7) for c in range(5)], [coarse_far(1, c, 7) for c in range(5)]], "COARSE",
         (16, [[coarse_near(o, c, 7) for c in range(5)] for o in range(2)])),
        ("two-dt-1-at-31", objects(1, 2, {}), 1, False, [False] * 2,
         [[row(0, c, 1) for c in range(5)], [near(1, c, 1) for c in range(5)]], "FINE",
         (31, [[near(o, c, 1) for c in range(5)] for o in range(2)])),
        # 单带零行在 I 帧的第一个数据点占 1 位、第二个数据点占 2 位：对象 0 的两个零行共省 6 位，多于 5 个存在标志，
        # 只算第一个数据点则只省 2 位。
        ("two-sparse-1", objects(1, 2, {0: [3, 4], 1: [4]}), 1, True, [False] * 2, None, "FINE",
         (16, objects(1, 2, {0: [3, 4], 1: [4]}))),
    ]
    two_points = []
    two_point_vectors = []
    for label, rows, nb, sparse, absent, previous, quant, second in two_cases:
        bits = ajoc_bits(rows, nb, sparse, absent, previous, quant, second)
        print(f"ajoc {label:15} {len(bits):5}")
        two_points.append(f"{label}:{bits}\n")
        # 字段同 --dependent-vectors。前帧是一个数据点的 I 帧，其各行即本帧的前值；上一帧缺席或本帧缺席的对象取全零。
        middle = (LEVELS[("DRY", quant)] - 1) // 2
        zero_matrix = [[middle] * nb for _ in range(5)]
        if previous is None:
            prior, prior_absent = rows, [False] * len(rows)
        else:
            prior = [zero_matrix if p is None or off else p for p, off in zip(previous, absent, strict=True)]
            prior_absent = [p is None for p in previous]
        all_present = [False] * len(rows)
        vector = dict(name=label, bands=nb, quant=quant, start=second[0], rows=rows, second=second[1],
                      sparse=sparse, absent=absent, prior=prior, prior_absent=prior_absent,
                      time=previous is not None,
                      prime=ajoc_bits(prior, nb, False, prior_absent, None, quant),
                      prime_absolute=ajoc_bits(prior, nb, False, all_present, None, quant),
                      current=bits,
                      absolute=ajoc_bits(rows, nb, False, all_present, None, quant, second))
        if previous is None:
            vector["iframe_time"] = ajoc_bits(rows, nb, sparse, absent, None, quant, second, iframe_time=True)
        two_point_vectors.append(vector)
    print("two-point ajoc sha256", hashlib.sha256("".join(two_points).encode()).hexdigest())
    if args.two_point_vectors:
        args.two_point_vectors.write_text(json.dumps(two_point_vectors), encoding="utf-8")

    # ADR-0015 M8-3 的 wet 行：对象 o、去相关器 d、参数带 b 取 (11o + 17d + 3b + 2) mod nquant。wet_near 逐带偏 −1、0、+1，
    # wet_far 偏 nquant 的一半；wet_zero 为全零行。dry 行沿用上面的公式。
    def wet_row(o: int, d: int, nb: int, n: int = 41) -> list[int]:
        return [(11 * o + 17 * d + 3 * b + 2) % n for b in range(nb)]

    def wet_rows(nb: int, count: int, decorr: int, zero_rows: dict[int, list[int]], n: int = 41) -> list:
        middle = (n - 1) // 2
        return [[[middle] * nb if d in zero_rows.get(o, []) else wet_row(o, d, nb, n) for d in range(decorr)]
                for o in range(count)]

    def wet_near(o: int, d: int, nb: int, n: int = 41) -> list[int]:
        return [(v + (o + d + b) % 3 - 1) % n for b, v in enumerate(wet_row(o, d, nb, n))]

    def wet_far(o: int, d: int, nb: int, n: int = 41) -> list[int]:
        return [(v + (n - 1) // 2) % n for v in wet_row(o, d, nb, n)]

    def wet_zero_rows(nb: int, decorr: int, n: int = 41) -> list[list[int]]:
        return [[(n - 1) // 2] * nb for _ in range(decorr)]

    wet_n = LEVELS[("WET", "COARSE")]
    z3 = [zero] * 3
    # wet-sparse-3：对象 0 只有一路 dry 零行（省 3 位），两行 wet 零行另省 6 位，合计 9 位多于 5 + 3 个存在标志；
    # 对象 1 的两路 dry 零行只省 6 位，仍写稠密矩阵。
    sparse_3_rows = [[row(0, c, 3) for c in range(4)] + [z3], [row(1, c, 3) for c in range(3)] + [z3, z3]]
    wet_cases = [
        # 标签、dry 行、带数、稀疏、缺席、dry 前值、量化、第二个数据点、各数据点的 wet 行、wet 前值
        ("wet-1-23", objects(23, 2, {}), 23, False, [False] * 2, None, "FINE", None,
         [wet_rows(23, 2, 1, {})], None),
        ("wet-3-7", objects(7, 3, {}), 7, False, [False] * 3, None, "FINE", None,
         [wet_rows(7, 3, 3, {})], None),
        ("wet-7-5", objects(5, 2, {}), 5, False, [False] * 2, None, "FINE", None,
         [wet_rows(5, 2, 7, {})], None),
        ("wet-zero-1-15", objects(15, 2, {}), 15, False, [False] * 2, None, "FINE", None,
         [wet_rows(15, 2, 1, {0: [0], 1: [0]})], None),
        ("wet-sparse-23", objects(23, 3, {0: [1, 2, 3, 4], 1: [2]}), 23, True, [False] * 3, None, "FINE", None,
         [wet_rows(23, 3, 3, {0: [1, 2], 1: [0]})], None),
        ("wet-sparse-3", sparse_3_rows, 3, True, [False] * 2, None, "FINE", None,
         [wet_rows(3, 2, 3, {0: [0, 2]})], None),
        ("wet-absent-5", objects(5, 3, {1: every}), 5, True, [False, True, False], None, "FINE", None,
         [wet_rows(5, 3, 2, {1: [0, 1]})], None),
        ("wet-coarse-7", objects(7, 2, {}, coarse_n), 7, False, [False] * 2, None, "COARSE", None,
         [wet_rows(7, 2, 3, {}, wet_n)], None),
        ("wet-dt-23", objects(23, 2, {}), 23, False, [False] * 2,
         [[near(0, c, 23) for c in range(5)], [far(1, c, 23) for c in range(5)]], "FINE", None,
         [wet_rows(23, 2, 2, {})],
         [[wet_near(0, d, 23) for d in range(2)], [wet_far(1, d, 23) for d in range(2)]]),
        ("wet-dt-sparse-7", objects(7, 3, {0: [1, 2, 3, 4], 1: [2]}), 7, True, [False] * 3,
         sparse_previous_7, "FINE", None, [wet_rows(7, 3, 3, {0: [1, 2], 1: [0]})],
         [[wet_near(0, 0, 7)] + wet_zero_rows(7, 2), [wet_far(1, 0, 7), wet_near(1, 1, 7), wet_near(1, 2, 7)],
          None]),
        ("wet-dt-nowet-7", objects(7, 2, {}), 7, False, [False] * 2,
         [[near(0, c, 7) for c in range(5)], [far(1, c, 7) for c in range(5)]], "FINE", None,
         [wet_rows(7, 2, 2, {})], None),
        ("wet-two-23", objects(23, 2, {}), 23, False, [False] * 2, None, "FINE",
         (16, [[near(o, c, 23) for c in range(5)] for o in range(2)]),
         [wet_rows(23, 2, 2, {}), [[wet_near(o, d, 23) for d in range(2)] for o in range(2)]], None),
        ("wet-two-dt-sparse-7", objects(7, 3, {0: [1, 2, 3, 4], 1: [2]}), 7, True, [False] * 3,
         sparse_previous_7, "FINE", (16, second_sparse_7),
         [wet_rows(7, 3, 3, {0: [1, 2], 1: [0]}),
          [[wet_near(0, 0, 7), wet_near(0, 1, 7), wet_zero_rows(7, 1)[0]],
           [wet_zero_rows(7, 1)[0], wet_near(1, 1, 7), wet_far(1, 2, 7)],
           [wet_near(2, d, 7) for d in range(3)]]],
         [[wet_near(0, 0, 7)] + wet_zero_rows(7, 2), [wet_far(1, 0, 7), wet_near(1, 1, 7), wet_near(1, 2, 7)],
          None]),
        ("wet-two-coarse-dt-7", objects(7, 2, {}, coarse_n), 7, False, [False] * 2,
         [[coarse_near(0, c, 7) for c in range(5)], [coarse_far(1, c, 7) for c in range(5)]], "COARSE",
         (16, [[coarse_near(o, c, 7) for c in range(5)] for o in range(2)]),
         [wet_rows(7, 2, 3, {}, wet_n), [[wet_near(o, d, 7, wet_n) for d in range(3)] for o in range(2)]],
         [[wet_near(0, d, 7, wet_n) for d in range(3)], [wet_far(1, d, 7, wet_n) for d in range(3)]]),
    ]
    wet_lines = []
    wet_vectors = []
    for label, rows, nb, sparse, absent, previous, quant, second, wet, wet_previous in wet_cases:
        bits = ajoc_bits(rows, nb, sparse, absent, previous, quant, second, wet=wet, wet_previous=wet_previous)
        print(f"ajoc {label:19} {len(bits):5}")
        wet_lines.append(f"{label}:{bits}\n")
        # 字段同 --two-point-vectors，另有 decorrelators、wet（各数据点的 wet 行）与 wet_prior。前帧是一个数据点的
        # I 帧，其各行即本帧的前值；上一帧缺席或本帧缺席的对象取全零，没有 wet 前值的对象 wet 行也取全零。
        decorr = len(wet[0][0])
        middle = (LEVELS[("DRY", quant)] - 1) // 2
        wet_middle = (LEVELS[("WET", quant)] - 1) // 2
        zero_matrix = [[middle] * nb for _ in range(5)]
        zero_wet = [[wet_middle] * nb for _ in range(decorr)]
        if previous is None:
            prior, prior_absent, wet_prior = rows, [False] * len(rows), wet[0]
        else:
            prior = [zero_matrix if p is None or off else p for p, off in zip(previous, absent, strict=True)]
            prior_absent = [p is None for p in previous]
            wet_prior = [zero_wet if wet_previous is None or wet_previous[o] is None or off else wet_previous[o]
                         for o, off in enumerate(absent)]
        all_present = [False] * len(rows)
        vector = dict(name=label, bands=nb, quant=quant, decorrelators=decorr, rows=rows, wet=wet,
                      start=None if second is None else second[0], second=None if second is None else second[1],
                      sparse=sparse, absent=absent, prior=prior, wet_prior=wet_prior, prior_absent=prior_absent,
                      time=previous is not None,
                      prime=ajoc_bits(prior, nb, False, prior_absent, None, quant, wet=[wet_prior]),
                      prime_absolute=ajoc_bits(prior, nb, False, all_present, None, quant, wet=[wet_prior]),
                      current=bits,
                      absolute=ajoc_bits(rows, nb, False, all_present, None, quant, second, wet=wet))
        wet_vectors.append(vector)
    print("wet ajoc sha256", hashlib.sha256("".join(wet_lines).encode()).hexdigest())
    if args.wet_vectors:
        args.wet_vectors.write_text(json.dumps(wet_vectors), encoding="utf-8")

    # ADR-0016 M8-4 的逐对象带数。表 28 给出各带数下每个 QMF 子带所属的参数带。
    table28 = subband_bands(args.spec_dir, band_counts)

    def regroup(values: list[int], nb: int, k: int) -> list[int] | None:
        # nb 带的一行展开到 64 个子带后，能由 k 带的一行逐子带相同地表示时给出该行，否则为 None。
        subbands = [values[pb] for pb in table28[nb]]
        groups = [{v for v, pb in zip(subbands, table28[k]) if pb == band} for band in range(k)]
        return [min(group) for group in groups] if all(len(group) == 1 for group in groups) else None

    def widen(values: list[int], k: int, nb: int) -> list[int]:
        # 由 k 带的一行构造 nb 带的一行：nb 带的每个参数带取其首个子带所在 k 带的值。nb 带细分 k 带时两者展开相同。
        return [values[table28[k][table28[nb].index(band)]] for band in range(nb)]

    def reduced_bits(rows: list, nb: int, sparse: bool, absent: list[bool], previous: list | None = None,
                     previous_bands: list[int] | None = None, quant: str = "FINE",
                     second: tuple | None = None) -> tuple[list[int], str]:
        # rows、second 的各行与 previous 都按流的带数 nb 给出，previous_bands[o] 为上一帧对象 o 写出的带数。逐个存在对象
        # 在表 78 不多于 nb 的带数中找出两个数据点各行都能表示的带数，各写一遍整段 ajoc()，取最短者，等长取较少的带数。
        # 其他对象的配置和数据与该对象无关，所以只改一个对象时，整段位长之差只来自该对象。
        points = [rows] if second is None else [rows, second[1]]
        chosen = [nb] * len(rows)
        prior = None
        if previous is not None:
            prior = [None if p is None else [regroup(r, nb, previous_bands[o]) for r in p]
                     for o, p in enumerate(previous)]
            assert all(p is None or None not in p for p in prior), "前值在上一帧的带数下可表示"

        def written(choice: list[int]) -> str:
            layout = [[[regroup(r, nb, choice[o]) for r in matrix] for o, matrix in enumerate(point)]
                      for point in points]
            return ajoc_bits(layout[0], choice, sparse, absent, prior, quant,
                             None if second is None else (second[0], layout[1]), previous_bands=previous_bands)

        for o in range(len(rows)):
            if absent[o]:
                continue
            best = None
            for k in band_counts:
                if k > nb or any(regroup(r, nb, k) is None for point in points for r in point[o]):
                    continue
                length = len(written(chosen[:o] + [k] + chosen[o + 1:]))
                if best is None or length <= best[0]:
                    best = (length, k)
            chosen[o] = best[1]
        return chosen, written(chosen)

    def anchor(value: int, nb: int, n: int = 101) -> list[list[int]]:
        # 独占一路的固定增益对象：第 0 路各带同一索引，其余四路为零行。
        return [[value] * nb] + [[(n - 1) // 2] * nb for _ in range(4)]

    def widened(o: int, k: int, nb: int, n: int = 101) -> list[list[int]]:
        return [widen(row(o, c, k, n), k, nb) for c in range(5)]

    def silent(nb: int, n: int = 101) -> list[list[int]]:
        return [[(n - 1) // 2] * nb for _ in range(5)]

    mixed_23 = [anchor(70, 23), widened(1, 7, 23), [row(2, c, 23) for c in range(5)], silent(23), widened(4, 3, 23)]
    z7, z5 = [zero] * 7, [zero] * 5
    reduced_cases = [
        # 标签、流的带数、各行、稀疏、缺席、前值、前值的带数、量化、第二个数据点
        ("reduce-mixed-23", 23, mixed_23, False, [False] * 5, None, None, "FINE", None),
        ("reduce-sparse-23", 23, mixed_23, True, [False] * 5, None, None, "FINE", None),
        # 7 带与 3、5 带互不嵌套：对象 0 只能写 3 带，对象 1 只能写 5 带。
        ("reduce-nonnested-7", 7,
         [[[30] * 5 + [80] * 2] + [z7] * 4, [[10] + [60] * 5 + [90], [45] * 7] + [z7] * 3,
          [row(2, c, 7) for c in range(5)]], True, [False] * 3, None, None, "FINE", None),
        ("reduce-absent-5", 5, [[[20] * 5, [64] * 5] + [z5] * 3, silent(5), [row(2, c, 5) for c in range(5)]],
         True, [False, True, False], None, None, "FINE", None),
        ("reduce-3", 3, [anchor(40, 3), [row(1, c, 3) for c in range(5)]], False, [False] * 2, None, None,
         "FINE", None),
        # 依赖帧：对象 0 上一帧为单带；对象 1 上一帧 23 带且与本帧相同；对象 2 上一帧 7 带；对象 3 上一帧缺席。对象 4、5
        # 上一帧都是 3 带：对象 4 改写单带，只能用频率差分；对象 5 对上一帧做时间差分，仍写 3 带更短。对象 6 为零行。
        ("reduce-dt-23", 23,
         [anchor(70, 23), widened(1, 7, 23), widened(2, 7, 23), widened(3, 3, 23), anchor(74, 23), anchor(72, 23),
          silent(23)], True, [False] * 7,
         [anchor(68, 23), widened(1, 7, 23), [widen(near(2, c, 7), 7, 23) for c in range(5)], None, anchor(70, 23),
          anchor(70, 23), silent(23)],
         [1, 23, 7, 23, 3, 3, 3], "FINE", None),
        ("reduce-coarse-23", 23,
         [anchor(35, 23, coarse_n), widened(1, 7, 23, coarse_n), [row(2, c, 23, coarse_n) for c in range(5)]],
         True, [False] * 3, None, None, "COARSE", None),
        # 两个数据点共用一个带数：对象 2 的两点分别只能在细分 3 带和 7 带的带数下表示，公共的候选为 23、15、12 带。
        ("reduce-two-23", 23, [anchor(70, 23), widened(1, 7, 23), widened(2, 3, 23)], False, [False] * 3, None,
         None, "FINE",
         (16, [anchor(72, 23), [near(1, c, 23) for c in range(5)], widened(2, 7, 23)])),
        ("reduce-two-dt-23", 23, [anchor(70, 23), widened(1, 7, 23), widened(2, 3, 23)], True, [False] * 3,
         [anchor(68, 23), widened(1, 7, 23), widened(2, 3, 23)], [1, 7, 12], "FINE",
         (16, [anchor(72, 23), [widen(near(1, c, 7), 7, 23) for c in range(5)], widened(2, 7, 23)])),
    ]
    reduced_lines = []
    reduced_vectors = []
    for label, nb, rows, sparse, absent, previous, previous_bands, quant, second in reduced_cases:
        chosen, bits = reduced_bits(rows, nb, sparse, absent, previous, previous_bands, quant, second)
        print(f"ajoc {label:18} {len(bits):5} bands {chosen}")
        reduced_lines.append(f"{label}:{bits}\n")
        # 前帧是一个数据点的 I 帧：I 帧用例取本帧第一个数据点、各对象按本帧所选带数写出；依赖帧用例按 prior_bands
        # 写出，上一帧缺席的对象缺席，本帧缺席的对象取全零。对照按流的带数写出，全部对象存在，只用频率差分。
        middle = (LEVELS[("DRY", quant)] - 1) // 2
        if previous is None:
            prior, prior_absent, prior_bands = rows, [False] * len(rows), chosen
        else:
            prior = [[[middle] * nb for _ in range(5)] if p is None or off else p
                     for p, off in zip(previous, absent, strict=True)]
            prior_absent = [p is None for p in previous]
            prior_bands = previous_bands
        prior_layout = [[regroup(r, nb, prior_bands[o]) for r in matrix] for o, matrix in enumerate(prior)]
        all_present = [False] * len(rows)
        reduced_vectors.append(dict(
            name=label, bands=nb, quant=quant, object_bands=chosen, prior_bands=prior_bands,
            start=None if second is None else second[0], rows=rows, second=None if second is None else second[1],
            sparse=sparse, absent=absent, prior=prior, prior_absent=prior_absent, time=previous is not None,
            prime=ajoc_bits(prior_layout, prior_bands, False, prior_absent, None, quant),
            prime_absolute=ajoc_bits(prior, nb, False, all_present, None, quant),
            current=bits, absolute=ajoc_bits(rows, nb, False, all_present, None, quant, second)))
    print("reduced ajoc sha256", hashlib.sha256("".join(reduced_lines).encode()).hexdigest())
    if args.reduced_vectors:
        args.reduced_vectors.write_text(json.dumps(reduced_vectors), encoding="utf-8")


if __name__ == "__main__":
    main()
