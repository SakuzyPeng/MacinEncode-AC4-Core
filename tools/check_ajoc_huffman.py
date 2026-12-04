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

用法：

    python3 tools/check_ajoc_huffman.py [--spec-dir DIR] [--dependent-vectors LOCAL.json] [--coarse-vectors LOCAL.json]
        [--two-point-vectors LOCAL.json]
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

ATTACHMENT_ID = "TS103190-2:v1.3.1:attachment"
C_FILE = "ts_103190_tables_part2.c"

# 伪代码 16 的量化等级数（`TS103190-2:v1.3.1:5.7.3.2`），依 Rust 测试的顺序排列。
LEVELS = {("DRY", "COARSE"): 51, ("DRY", "FINE"): 101, ("WET", "COARSE"): 21, ("WET", "FINE"): 41}


def attachment_source(spec_dir: Path) -> str:
    manifest = json.loads((spec_dir / "MANIFEST.json").read_text(encoding="utf-8"))
    entry = next(d for d in manifest["documents"] if d["id"] == ATTACHMENT_ID)
    data = (spec_dir / entry["file"]).read_bytes()
    if len(data) != entry["bytes"] or hashlib.sha256(data).hexdigest() != entry["sha256"]:
        sys.exit(f"{entry['file']} does not match MANIFEST")
    with zipfile.ZipFile(io.BytesIO(data)) as archive:
        return archive.read(C_FILE).decode("ascii")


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

    # ajoc(5, N)：ajoc_ctrl_info() 与 ajoc_data()，没有去相关器，一个数据点从时隙 0 一步切换。缺省为细量化 dry。
    band_counts = [23, 15, 12, 9, 7, 5, 3, 1]  # 表 78，下标即 ajoc_num_bands_code
    zero = 50  # 细量化 dry 的中点 (nquant − 1) / 2，伪代码 16

    def row(o: int, c: int, nb: int, n: int = 101) -> list[int]:
        return [(13 * o + 31 * c + 7 * b + 5) % n for b in range(nb)]

    def ajoc_bits(rows: list[list[list[int]]], nb: int, sparse: bool, absent: list[bool],
                  previous: list | None = None, quant: str = "FINE", second: tuple | None = None,
                  iframe_time: bool = False) -> str:
        # previous 为 None 时 ajoc_b_nodt = 1，只用 b_dfonly 的频率差分。否则是依赖帧（ADR-0012 M7-2）：ajoc_b_nodt = 0，
        # b_dfonly 为假，每个写出的行都带 diff_type（6.2.5.3、6.2.5.5）。previous[o] 是解码端上一帧按伪代码 16 还原的
        # 索引，稀疏矩阵省略的行为中点 (nquant − 1) / 2；上一帧存在的对象逐行取频率差分与时间差分中较短者，等长取频率差分。
        # previous[o] 为 None 表示该对象上一帧缺席，没有可用前值，只写 diff_type = 0 的频率差分。
        # quant 为所有对象共用的量化方式，rows 与 previous 都是该方式下的索引（ADR-0013 M8-1）。
        # second 为 (起始时隙, 各对象的行) 时写第二个数据点（ADR-0014 M8-2），第一个数据点仍从时隙 0 起。第二个数据点的
        # 每行都写 diff_type：伪代码 16 在每个数据点之后更新 mtx_dry_q_prev，所以前值是同一帧第一个数据点的同一行。
        # I 帧只写 diff_type = 0 的频率差分；iframe_time 为真时改按 6.2.5.3 的字面读法也取较短者，只用于实解对照。
        code = band_counts.index(nb)
        middle = (LEVELS[("DRY", quant)] - 1) // 2

        def coded_row(o, c, values):
            if previous is None:
                return frequency_bits("DRY", quant, values)
            if previous[o] is None:
                return "0" + frequency_bits("DRY", quant, values)
            return encode("DRY", quant, values, "cheaper", previous[o][c])[1]

        def second_row(o, c, values):
            if previous is None and not iframe_time:
                return "0" + frequency_bits("DRY", quant, values)
            return encode("DRY", quant, values, "cheaper", rows[o][c])[1]

        points = [rows] if second is None else [rows, second[1]]
        starts = [0] if second is None else [0, second[0]]
        assert all(len(point) == len(rows) for point in points), "各数据点的对象数相同"
        assert starts == sorted(set(starts)) and starts[-1] < 32, "起始时隙递增且不超过 31"
        words = [[[coded_row(o, c, r) for c, r in enumerate(obj)] for o, obj in enumerate(rows)]]
        if second is not None:
            words.append([[second_row(o, c, r) for c, r in enumerate(obj)] for o, obj in enumerate(second[1])])
        plan = []
        for o in range(len(rows)):
            # 稀疏掩码由各数据点共用：只有每个数据点都为零的行可以省略。
            zeros = [all(all(v == middle for v in point[o][c]) for point in points) for c in range(5)]
            if absent[o]:
                assert all(zeros), "缺席对象须全为零行"
                plan.append("absent")
                continue
            saved = sum(len(point[o][c]) for point in words for c in range(5) if zeros[c])
            plan.append([not z for z in zeros] if sparse and saved > 5 else None)
        bits = "000"  # ajoc_num_decorr
        bits += "".join("0" if p == "absent" else "1" for p in plan)  # ajoc_object_present
        bits += format(len(points), "02b")  # ajoc_num_dpoints
        for start in starts:
            bits += format(start, "05b") + "000000"  # ajoc_start_pos、ajoc_ramp_len_minus1
        for p in plan:
            if p == "absent":
                continue
            quant_select = "1" if quant == "COARSE" else "0"
            bits += format(code, "03b") + quant_select + ("1" if p else "0")  # 带数码、ajoc_quant_select、ajoc_sparse_select
            if p:
                bits += "".join("1" if present else "0" for present in p)  # ajoc_mix_mtx_dry_present
        bits += "1" if previous is None else "0"  # ajoc_b_nodt
        for o, p in enumerate(plan):
            if p == "absent":
                continue
            for point in words:
                for c, word in enumerate(point[o]):
                    if p is None or p[c]:
                        bits += word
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


if __name__ == "__main__":
    main()
