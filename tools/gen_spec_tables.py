#!/usr/bin/env python3
"""从本地规范文件生成 ASF 长帧编码和 A-JOC 参数编码所需的码表（ADR-0003 第 10 条、ADR-0007）。

只读取 spec/ 下字节数与 SHA-256 都和 spec/MANIFEST.json 一致的文件，生成结果写进构建目录，不提交。
输出目录缺省为 $CARGO_TARGET_DIR/spec-tables，未设置该变量时为仓库的 target/spec-tables。
生成内容：

- ASF 比例因子码本与 1–11 号频谱码本：码长和码字来自附件 ts_103190_tables.c（表 A.1–A.12）；
- 各码本的 codebook_length、cb_mod、cb_off（表 A.1–A.12）与 CB_DIM、UNSIGNED_CB（表 A.14、A.15）：来自 PDF 正文；
- 48 kHz、2048 点变换的比例因子频带偏移：来自 PDF 正文表 B.4，频带数核对表 B.1；
- QMF 窗 QWIN：来自附件 C 文件（表 D.3），用于局部细化回放和 QMF 延迟验证；
- 选用 A-JOC 时，Part 2 附件提供 12 本 Huffman 码本的码长与码字，PDF 表 A.1–A.12 提供
  codebook_length 与 cb_off，表 78 提供参数带数映射，表 28 提供 QMF 子带到参数带的映射，
  表 29、30 提供粗、细量化 dry 值，表 31、32 提供粗、细量化 wet 值；去相关器沿用 Part 1 表 198 的子带区域和
  表 199–201 的系数（ADR-0015）；M3 的静态下混另从 TS 103 448 表 A.3 读取 5.0 的声像目标，共同生成 ajoc_tables.rs。
- A-SPX 只用于 A-JOC 的动态核心，所以选用 A-JOC 时另从 Part 1 附件读取 M4-2 所用两本 F0 码本的码长与码字，
  PDF 表 A.16、A.28 提供 codebook_length，生成 aspx_tables.rs（ADR-0009 第 3 条）。

PDF 的页码按 MANIFEST 固定的文件取得；文件变了，哈希核对会先失败。

用法：

    python3 tools/gen_spec_tables.py [--tables asf|ajoc|all] [--spec-dir DIR] [--out DIR]
    缺省只生成 ASF 码表。构建使用的 feature 与绝对路径见脚本输出。

需要 Python 3.9 或更新版本和 pypdf，已在 Python 3.13、pypdf 6.17.0 上验证。
"""

from __future__ import annotations

import argparse
import hashlib
import io
import json
import os
import re
import sys
import zipfile
from fractions import Fraction
from pathlib import Path

PART1_PDF = "TS103190-1:v1.4.1"
PART1_ATTACHMENT = "TS103190-1:v1.4.1:attachment"
C_FILE = "ts_103190_tables.c"

# MANIFEST 固定了 PDF 的字节，下列页码（从 1 起）随之固定；解析时仍核对页内标题。
PAGES_ANNEX_A = (273, 274, 275)
PAGES_TABLE_B1 = (283,)
PAGES_TABLE_B4 = (284, 285)

TRANSFORM_LENGTH = 2048
SPECTRUM_CODEBOOKS = range(1, 12)

OUTPUT_NAME = "asf_tables.rs"

PART2_PDF = "TS103190-2:v1.3.1"
PART2_ATTACHMENT = "TS103190-2:v1.3.1:attachment"
PART2_C_FILE = "ts_103190_tables_part2.c"
PAGE_PART2_TABLE_28 = 82
PAGES_PART2_TABLE_29 = (83, 84)
PAGES_PART2_TABLE_30 = (84, 85, 86)
PAGES_PART2_TABLES_31_32 = (86, 87)
PAGE_PART2_TABLE_78 = 175
PAGES_PART2_ANNEX_A11 = (209, 210)

# 伪代码 16 的量化等级数：dry 粗量化 51、细量化 101，wet 粗量化 21、细量化 41（`TS103190-2:v1.3.1:5.7.3.2`）。
AJOC_LEVELS = {("DRY", "COARSE"): 51, ("DRY", "FINE"): 101, ("WET", "COARSE"): 21, ("WET", "FINE"): 41}
AJOC_HCB_TYPES = ("F0", "DF", "DT")

AJOC_OUTPUT_NAME = "ajoc_tables.rs"

# M4-2 的 A-SPX 子集只用两本 F0 码本：FIXFIX 单包络使 aspx_qmode_env 取 0，即 1.5 dB 量化；
# 两声道独立电平；每个包络只有一个子带组，频率方向只编码首组（`TS103190-1:v1.4.1:4.2.12.2`、
# `TS103190-1:v1.4.1:4.2.12.9`、伪代码 79）。
ASPX_CODEBOOKS = ("ASPX_HCB_ENV_LEVEL_15_F0", "ASPX_HCB_NOISE_LEVEL_F0")
PAGES_ASPX_CODEBOOKS = (275, 276, 277)
ASPX_OUTPUT_NAME = "aspx_tables.rs"

# M3 静态下混的点声源声像目标（ADR-0008 第 5 条）。
OAR_PDF = "TS103448:v1.1.1"
PAGES_OAR_TARGETS = (35, 36, 37)
# TS 103 448 表 A.3、A.8、A.7、A.5 的扬声器顺序。依据 M4 样本的列序，
# 3/4/4 需要把后角 Lb/Rb 移到最后，其他三种布局与声像表同序。
FRONT = ("L", "R", "C")
FLOOR = FRONT + ("Ls", "Rs")
TOP = ("Tfl", "Tfr", "Tbl", "Tbr")
OAR_LAYOUTS = {
    3: FLOOR,
    8: FLOOR + ("Tl", "Tr"),
    7: FLOOR + TOP,
    5: FRONT + ("Lss", "Rss", "Lb", "Rb") + TOP,
}

# A-JOC 在 64 个 QMF 子带上工作（`TS103190-2:v1.3.1:5.7.3.1` 表 28）。
QMF_SUBBANDS = 64
# 表 30 的步长：印刷的两端为 −5,00488281 和 5,004882813，即 ±50 × 205/2048（`TS103190-2:v1.3.1:5.7.3.3`）。
FINE_DRY_STEP = Fraction(205, 2048)
# 表 29 的两端同为 ±5,0048828，51 级的步长是细量化的两倍。5.7.3.3 称 dry 值按均匀量化反量化。
COARSE_DRY_STEP = 2 * FINE_DRY_STEP
# 表 31、32 的两端为 ±2,001953125，即 ±10 × 410/2048 与 ±20 × 205/2048：wet 的粗、细量化步长与 dry 相同。
LEVEL_TABLES = {
    ("DRY", "COARSE"): (29, "Table 29: Coarse dequantization of A-JOC dry values", "Table 30:", COARSE_DRY_STEP),
    ("DRY", "FINE"): (30, "Table 30: Fine dequantization of A-JOC dry values", "Table 31:", FINE_DRY_STEP),
    ("WET", "COARSE"): (31, "Table 31: Coarse dequantization of A-JOC wet values", "Table 32:", COARSE_DRY_STEP),
    ("WET", "FINE"): (32, "Table 32: Fine dequantization of the wet values", "5.7.3.4 ", FINE_DRY_STEP),
}

# A-JOC 的去相关器与 A-CPL 相同（`TS103190-2:v1.3.1:5.7.3.5`）：Part 1 表 198 的三个子带区域，
# 表 199–201 依次给出各区域 D0、D1、D2 的系数 a[i]（`TS103190-1:v1.4.1:5.7.7.4`）。
PAGES_PART1_TABLES_198_201 = (235, 236)
DECORRELATORS = ("D0", "D1", "D2")
DECORRELATOR_MAX_LENGTH = 7


def fail(message: str) -> None:
    sys.exit(f"gen_spec_tables: {message}")


def load_documents(spec_dir: Path) -> dict[str, dict]:
    manifest_path = spec_dir / "MANIFEST.json"
    try:
        manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
    except OSError as error:
        fail(f"cannot read {manifest_path}: {error}")
    if manifest.get("schema") != 1:
        fail(f"{manifest_path}: unsupported schema {manifest.get('schema')!r}")
    return {document["id"]: document for document in manifest["documents"]}


def verified_bytes(spec_dir: Path, documents: dict[str, dict], document_id: str) -> bytes:
    document = documents.get(document_id)
    if document is None:
        fail(f"MANIFEST has no document {document_id}")
    path = spec_dir / document["file"]
    try:
        data = path.read_bytes()
    except OSError as error:
        fail(f"cannot read {path}: {error}; fetch it from {document['url']}")
    digest = hashlib.sha256(data).hexdigest()
    if len(data) != document["bytes"] or digest != document["sha256"]:
        fail(
            f"{path} does not match MANIFEST ({len(data)} bytes, sha256 {digest}; "
            f"expected {document['bytes']} bytes, sha256 {document['sha256']})"
        )
    return data


def parse_c_arrays(source: str, names: set[str], c_file: str = C_FILE) -> dict[str, list[int]]:
    """读取 names 中的一维整数数组。先去掉注释，每项必须是十进制或十六进制整数字面量。"""
    source = re.sub(r"/\*.*?\*/", " ", source, flags=re.S)
    source = re.sub(r"//[^\n]*", " ", source)
    pattern = re.compile(r"\bconst\s+int(?:32)?\s+(\w+)\s*\[(\d+)\]\s*=\s*\{([^{}]*)\}\s*;")
    arrays: dict[str, list[int]] = {}
    for name, count, body in pattern.findall(source):
        if name not in names:
            continue
        if name in arrays:
            fail(f"{c_file} defines {name} twice")
        items = [item.strip() for item in body.split(",")]
        if items and not items[-1]:
            items.pop()
        values = []
        for item in items:
            if re.fullmatch(r"0[xX][0-9a-fA-F]+", item):
                values.append(int(item, 16))
            elif re.fullmatch(r"[0-9]+", item):
                values.append(int(item, 10))
            else:
                fail(f"{c_file}: {name} has a non-integer entry {item!r}")
        if len(values) != int(count):
            fail(f"{c_file}: {name} declares {count} entries but lists {len(values)}")
        arrays[name] = values
    missing = sorted(names - arrays.keys())
    if missing:
        fail(f"{c_file} lacks {', '.join(missing)}")
    return arrays


def parse_c_float_array(source: str, name: str, count: int) -> list[float]:
    """读取一维浮点数组。先去掉注释，每项必须是十进制浮点字面量。"""
    source = re.sub(r"/\*.*?\*/", " ", source, flags=re.S)
    source = re.sub(r"//[^\n]*", " ", source)
    match = re.search(rf"\bconst\s+float\s+{name}\s*\[{count}\]\s*=\s*\{{([^{{}}]*)\}}\s*;", source)
    if match is None:
        fail(f"{C_FILE} lacks float {name}[{count}]")
    items = [item.strip() for item in match.group(1).split(",")]
    if items and not items[-1]:
        items.pop()
    literal = re.compile(r"[-+]?(?:\d+(?:\.\d*)?|\.\d+)(?:[eE][-+]?\d+)?[fF]?")
    if len(items) != count or not all(literal.fullmatch(item) for item in items):
        fail(f"{C_FILE}: {name} should list {count} decimal floats")
    return [float(item.rstrip("fF")) for item in items]


def page_texts(pdf_bytes: bytes, pages: tuple[int, ...]) -> list[str]:
    try:
        import pypdf
    except ImportError:
        fail("pypdf is required: python3 -m pip install pypdf")
    reader = pypdf.PdfReader(io.BytesIO(pdf_bytes))
    return [reader.pages[page - 1].extract_text() for page in pages]


def parse_codebook_parameters(text: str) -> dict[str, dict[str, int]]:
    """表 A.1–A.12：每个码本的 codebook_length、cb_mod、cb_mod2、cb_mod3、cb_off。"""
    start = text.find("Table A.1:")
    end = text.find("Table A.13:")
    if start < 0 or end < 0:
        fail("cannot locate tables A.1 to A.12")
    parameters: dict[str, dict[str, int]] = {}
    current = None
    for line in text[start:end].splitlines():
        line = line.strip()
        if match := re.fullmatch(r"Codebook name\s+(ASF_HCB_\w+)", line):
            current = parameters.setdefault(match.group(1), {})
        elif match := re.fullmatch(r"(codebook_length|cb_mod|cb_mod2|cb_mod3|cb_off)\s+(\d+)", line):
            if current is None:
                fail(f"parameter before codebook name: {line!r}")
            current[match.group(1)] = int(match.group(2))
    return parameters


def parse_codebook_row(text: str, label: str, convert) -> list:
    """表 A.14、A.15：码本 1–11 各一项。"""
    for line in text.splitlines():
        tokens = line.split()
        if tokens and tokens[0] == label and len(tokens) == 12:
            return [convert(token) for token in tokens[1:]]
    fail(f"cannot locate the {label} row")


def parse_boolean(token: str) -> bool:
    if token not in ("true", "false"):
        fail(f"unexpected UNSIGNED_CB value {token!r}")
    return token == "true"


def parse_num_sfb(text: str) -> int:
    """表 B.1：48 kHz 下变换长度 2048 的频带数。"""
    section = text[text.find("Table B.1:"):text.find("Table B.2:")]
    for line in section.splitlines():
        if match := re.fullmatch(r"2 048 (\d+)", line.strip()):
            return int(match.group(1))
    fail("cannot locate the 2 048 row of table B.1")


def parse_offset_group(group: str) -> tuple[int, list[int]]:
    """表 B.4 一行中的一组：频带号，随后是各列偏移。千位数字写作“一位数 空格 三位数”。"""
    tokens = group.split()
    if not tokens or not tokens[0].isdigit():
        fail(f"unexpected table B.4 group {group!r}")
    sfb = int(tokens[0])
    values = []
    index = 1
    while index < len(tokens):
        token = tokens[index]
        if not token.isdigit():
            fail(f"unexpected table B.4 token {token!r} in {group!r}")
        following = tokens[index + 1] if index + 1 < len(tokens) else ""
        if len(token) == 1 and len(following) == 3 and following.isdigit():
            values.append(int(token) * 1000 + int(following))
            index += 2
        else:
            values.append(int(token))
            index += 1
    return sfb, values


def parse_sfb_offsets(text: str, num_sfb: int) -> list[int]:
    """表 B.4 第一列（2 048@48）的偏移，频带 0 到 num_sfb。"""
    section = text[text.find("Table B.4:"):text.find("Table B.5:")]
    first_column: dict[int, int] = {}
    for line in section.splitlines():
        line = line.strip()
        if not re.fullmatch(r"\d[\d -]*", line):
            continue
        for group in line.split(" - "):
            group = group.strip(" -")
            if not group:
                continue
            sfb, values = parse_offset_group(group)
            if not values:
                fail(f"table B.4 row for sfb {sfb} has no offsets")
            if sfb in first_column and first_column[sfb] != values[0]:
                fail(f"table B.4 lists sfb {sfb} twice with different offsets")
            first_column[sfb] = values[0]
    try:
        return [first_column[sfb] for sfb in range(num_sfb + 1)]
    except KeyError as missing:
        fail(f"table B.4 has no offset for sfb {missing}")


def check_prefix_code(name: str, lengths: list[int], codes: list[int]) -> None:
    if any(not 1 <= length <= 32 for length in lengths):
        fail(f"{name}: code length outside 1..=32")
    if any(code >> length for code, length in zip(codes, lengths)):
        fail(f"{name}: a codeword does not fit its length")
    words = sorted(format(code, f"0{length}b") for code, length in zip(codes, lengths))
    for shorter, longer in zip(words, words[1:]):
        if longer.startswith(shorter):
            fail(f"{name}: {shorter} is a prefix of {longer}")
    if sum(Fraction(1, 2**length) for length in lengths) != 1:
        fail(f"{name}: the code is not complete (Kraft sum is not 1)")


def build_tables(spec_dir: Path) -> tuple[str, list[tuple[str, str]]]:
    documents = load_documents(spec_dir)
    pdf = verified_bytes(spec_dir, documents, PART1_PDF)
    attachment = verified_bytes(spec_dir, documents, PART1_ATTACHMENT)
    sources = [(PART1_PDF, documents[PART1_PDF]["sha256"]), (PART1_ATTACHMENT, documents[PART1_ATTACHMENT]["sha256"])]

    codebook_names = ["ASF_HCB_SCALEFAC"] + [f"ASF_HCB_{number}" for number in SPECTRUM_CODEBOOKS]
    with zipfile.ZipFile(io.BytesIO(attachment)) as archive:
        source = archive.read(C_FILE).decode("ascii")
    arrays = parse_c_arrays(source, {f"{name}_{part}" for name in codebook_names for part in ("LEN", "CW")})
    qwin = parse_c_float_array(source, "QWIN", 640)
    # 表 D.3 的窗首项为 0，幅值关于第 320 项对称（第 128、256 项与其镜像项异号）；否则说明解析有误。
    if qwin[0] != 0 or any(abs(qwin[index]) != abs(qwin[640 - index]) for index in range(1, 320)):
        fail("QWIN magnitudes are not symmetric about entry 320")

    annex_a = "\n".join(page_texts(pdf, PAGES_ANNEX_A))
    if "Annex A (normative)" not in annex_a:
        fail(f"page {PAGES_ANNEX_A[0]} is not the start of Annex A")
    parameters = parse_codebook_parameters(annex_a)
    dims = parse_codebook_row(annex_a, "CB_DIM", int)
    unsigned = parse_codebook_row(annex_a, "UNSIGNED_CB", parse_boolean)

    table_b1 = "\n".join(page_texts(pdf, PAGES_TABLE_B1))
    num_sfb = parse_num_sfb(table_b1)
    table_b4 = "\n".join(page_texts(pdf, PAGES_TABLE_B4))
    offsets = parse_sfb_offsets(table_b4, num_sfb)
    if offsets[0] != 0 or offsets[-1] != TRANSFORM_LENGTH:
        fail(f"table B.4 offsets run from {offsets[0]} to {offsets[-1]}, expected 0 to {TRANSFORM_LENGTH}")
    if any(later <= earlier for earlier, later in zip(offsets, offsets[1:])):
        fail("table B.4 offsets are not strictly increasing")

    def codebook(name: str) -> tuple[list[int], list[int]]:
        lengths, codes = arrays.get(f"{name}_LEN"), arrays.get(f"{name}_CW")
        if lengths is None or codes is None:
            fail(f"{C_FILE} has no {name}_LEN or {name}_CW")
        declared = parameters.get(name, {}).get("codebook_length")
        if declared != len(lengths) or len(codes) != len(lengths):
            fail(f"{name}: table A gives {declared} entries, {C_FILE} gives {len(lengths)} and {len(codes)}")
        check_prefix_code(name, lengths, codes)
        return lengths, codes

    scalefac = codebook("ASF_HCB_SCALEFAC")
    spectrum = []
    for number, dim, is_unsigned in zip(SPECTRUM_CODEBOOKS, dims, unsigned):
        name = f"ASF_HCB_{number}"
        lengths, codes = codebook(name)
        modulus = parameters[name].get("cb_mod")
        offset = parameters[name].get("cb_off")
        if modulus is None or offset is None:
            fail(f"{name}: table A lacks cb_mod or cb_off")
        if dim not in (2, 4) or modulus**dim != len(lengths):
            fail(f"{name}: {len(lengths)} entries do not match cb_mod {modulus} and dimension {dim}")
        if dim == 4 and (parameters[name].get("cb_mod2"), parameters[name].get("cb_mod3")) != (modulus**2, modulus**3):
            fail(f"{name}: cb_mod2 or cb_mod3 do not match cb_mod")
        if is_unsigned and offset != 0:
            fail(f"{name}: an unsigned codebook must have cb_off 0")
        spectrum.append((number, dim, is_unsigned, modulus, offset, lengths, codes))

    return render(sources, num_sfb, offsets, scalefac, spectrum, qwin), sources


def render_codes(lengths: list[int], codes: list[int]) -> str:
    entries = [f"({length}, 0x{code:x})" for length, code in zip(lengths, codes)]
    rows = [", ".join(entries[index:index + 8]) for index in range(0, len(entries), 8)]
    return "[\n" + "".join(f"    {row},\n" for row in rows) + "]"


def render(sources, num_sfb, offsets, scalefac, spectrum, qwin) -> str:
    lines = [
        "// @generated by tools/gen_spec_tables.py. Do not edit and do not commit (AGENTS.md, ADR-0003 item 10).",
    ]
    lines += [f"// {document_id} sha256 {digest}" for document_id, digest in sources]
    lines += [
        "",
        "/// 生成码表所用规范文件的 MANIFEST 标识与 SHA-256，供测试核对 MANIFEST。",
        "#[cfg(test)]",
        f"pub(crate) const SOURCES: [(&str, &str); {len(sources)}] = [",
    ]
    lines += [f'    ("{document_id}", "{digest}"),' for document_id, digest in sources]
    lines += [
        "];",
        "",
        "/// 48 kHz、2048 点变换的频带数（`TS103190-1:v1.4.1` 表 B.1）。",
        f"pub(crate) const NUM_SFB: usize = {num_sfb};",
        "",
        "/// 48 kHz、2048 点变换的比例因子频带偏移（`TS103190-1:v1.4.1` 表 B.4）。",
        f"pub(crate) const SFB_OFFSETS: [u16; NUM_SFB + 1] = {offsets};",
        "",
        "/// ASF 比例因子码本 ASF_HCB_SCALEFAC 的（码长, 码字）（`TS103190-1:v1.4.1` 表 A.1）。",
        f"pub(crate) const SCALEFAC_CODES: [(u8, u32); {len(scalefac[0])}] = {render_codes(*scalefac)};",
        "",
        "/// ASF 频谱码本 1–11（`TS103190-1:v1.4.1` 表 A.2–A.12、A.14、A.15）。",
        f"pub(crate) const SPECTRUM_CODEBOOKS: [SpectrumCodebook; {len(spectrum)}] = [",
    ]
    for number, dim, is_unsigned, modulus, offset, lengths, codes in spectrum:
        lines += [
            "    SpectrumCodebook {",
            f"        number: {number},",
            f"        dim: {dim},",
            f"        unsigned: {'true' if is_unsigned else 'false'},",
            f"        modulus: {modulus},",
            f"        offset: {offset},",
            f"        codes: &{render_codes(lengths, codes)},".replace("\n", "\n        "),
            "    },",
        ]
    lines += [
        "];",
        "",
        "/// QMF 分析与合成窗 QWIN（`TS103190-1:v1.4.1` 表 D.3）。",
        f"pub(crate) const QWIN: [f64; {len(qwin)}] = [",
    ]
    lines += [f"    {', '.join(repr(value) for value in qwin[index:index + 6])}," for index in range(0, len(qwin), 6)]
    lines += ["];", ""]
    return "\n".join(lines)


def parse_ajoc_parameters(text: str) -> tuple[dict[str, dict[str, int]], dict[str, int]]:
    """Part 2 表 A.1–A.12：每本 A-JOC 码本的 codebook_length、cb_off 和表号。之后的 A-JCC 码本不计入。"""
    parameters: dict[str, dict[str, int]] = {}
    current = None
    for line in text.splitlines():
        line = line.strip()
        if match := re.fullmatch(r"Codebook name\s+(\w+)", line):
            current = parameters.setdefault(match.group(1), {}) if match.group(1).startswith("AJOC_HCB_") else None
        elif match := re.fullmatch(r"(codebook_length|cb_off)\s+(\d+)", line):
            if current is not None:
                current[match.group(1)] = int(match.group(2))
    tables = {name: int(number) for number, name in re.findall(r"Table A\.(\d+): A-JOC Huffman codebook (AJOC_HCB_\w+)", text)}
    return parameters, tables


def parse_ajoc_band_counts(text: str) -> list[int]:
    """按三位 ajoc_num_bands_code 的顺序读取 Part 2 表 78。"""
    table = re.search(
        r"Table 78:\s*ajoc_num_bands_code\s+ajoc_num_bands_code\s+ajoc_num_bands\s+"
        r"(.*?)\s+6\.3\.6\.2\.4\b", text, re.S,
    )
    if table is None:
        fail("cannot locate table 78 in Part 2")
    counts = []
    for line in table[1].splitlines():
        row = re.fullmatch(r"(\d+)\s+([1-9]\d*)", line.strip())
        if row is None or int(row[1]) != len(counts):
            fail(f"unexpected Part 2 table 78 row {line!r}")
        counts.append(int(row[2]))
    if len(counts) != 8 or len(set(counts)) != 8:
        fail("Part 2 table 78 should map eight codes to distinct band counts")
    return counts


def parse_ajoc_band_mapping(text: str, band_counts: list[int]) -> list[list[int]]:
    """Part 2 表 28：各参数带数下 64 个 QMF 子带所属的参数带，列按表 78 的码值顺序排列。"""
    table = re.search(
        r"Table 28: A-JOC parameter band to QMF subband mapping\s*\n"
        r"QMF subband A-JOC parameter band mapping dependent on ajoc_num_bands\s*\n"
        r"(.*?)\n\s*5\.7\.3\.2 Differential decoding", text, re.S,
    )
    if table is None:
        fail("cannot locate table 28 in Part 2")
    header, *rows = [line.strip() for line in table[1].splitlines() if line.strip()]
    if [int(value) for value in header.split()] != band_counts:
        fail(f"Part 2 table 28 columns {header!r} do not follow table 78 {band_counts}")
    columns: list[list[int]] = [[] for _ in band_counts]
    for row in rows:
        match = re.fullmatch(r"(\d+)(?:\s*-\s*(\d+))?((?:\s+\d+){%d})" % len(band_counts), row)
        if match is None:
            fail(f"unexpected Part 2 table 28 row {row!r}")
        first, last = int(match[1]), int(match[2] or match[1])
        if first != len(columns[0]) or last < first:
            fail(f"Part 2 table 28 row {row!r} does not continue at subband {len(columns[0])}")
        for column, band in zip(columns, match[3].split()):
            column.extend([int(band)] * (last - first + 1))
    for count, column in zip(band_counts, columns):
        # 每个参数带由相邻子带组成：子带 0 属于参数带 0，其后逐带不变或加 1，最后一个子带属于参数带 count − 1。
        steps = {later - earlier for earlier, later in zip(column, column[1:])}
        if len(column) != QMF_SUBBANDS or column[0] != 0 or column[-1] != count - 1 or not steps <= {0, 1}:
            fail(f"Part 2 table 28 does not split {QMF_SUBBANDS} subbands into {count} contiguous bands")
    return columns


def parse_ajoc_levels(text: str, kind: str, quant: str) -> list[float]:
    """Part 2 表 29–32：dry 或 wet 索引在粗、细量化下的反量化值。

    5.7.3.3 称其为均匀量化。印刷值的末位精度不一，逐项核对它们都在末位的半个单位内等于
    (q − (nquant − 1) / 2) × 步长，输出该精确值。细量化 dry 与 tools/check_ajoc_dry_quantization.py 的等级相同。
    """
    table, title, end_title, step = LEVEL_TABLES[(kind, quant)]
    start = text.find(title)
    end = text.find(end_title, start)
    if start < 0 or end < 0:
        fail(f"cannot locate table {table} in Part 2")
    rows = re.findall(r"^(\d+) (-?\d+(?:,\d+)?)\s*$", text[start:end], re.M)
    levels = AJOC_LEVELS[(kind, quant)]
    if [int(index) for index, _ in rows] != list(range(levels)):
        fail(f"Part 2 table {table} should list indices 0 to {levels - 1} in order")
    exact = [(index - levels // 2) * step for index in range(levels)]
    for (index, printed), value in zip(rows, exact):
        # 印刷值与真值之差不超过其末位的半个单位。
        rounding = Fraction(1, 2 * 10 ** len(printed.partition(",")[2]))
        if abs(Fraction(printed.replace(",", ".")) - value) > rounding:
            fail(f"Part 2 table {table} index {index} value {printed} is not ({index} - {levels // 2}) x {step}")
    return [float(value) for value in exact]


def parse_decorrelators(text: str) -> tuple[list[tuple[int, int, int]], list[list[list[float]]]]:
    """Part 1 表 198–201：去相关器各子带区域的首个子带、延迟、滤波器长度，以及 D0、D1、D2 的系数 a[i]。

    三个区域须依次覆盖 64 个 QMF 子带；每张系数表的行号为 0 到该区域的滤波器长度，a[0] 均为 1。
    系数按印刷的四位小数取值，输出时在滤波器长度之后补 0。
    """
    start = text.find("Table 198: Division of QMF subbands")
    end = text.find("Table 199:", start)
    if start < 0 or end < 0:
        fail("cannot locate table 198 in Part 1")
    regions = re.findall(r"^k(\d) (\d+)-(\d+) (\d+) (\d+)\s*$", text[start:end], re.M)
    if [int(name) for name, *_ in regions] != [0, 1, 2]:
        fail(f"Part 1 table 198 lists regions {regions}, expected k0, k1 and k2")
    bounds = [(int(first), int(last), int(delay), int(length)) for _, first, last, delay, length in regions]
    if bounds[0][0] != 0 or bounds[-1][1] != QMF_SUBBANDS - 1 or any(
        later[0] != earlier[1] + 1 for earlier, later in zip(bounds, bounds[1:])
    ):
        fail(f"Part 1 table 198 regions {bounds} do not cover {QMF_SUBBANDS} subbands in order")
    if max(length for *_, length in bounds) > DECORRELATOR_MAX_LENGTH:
        fail(f"Part 1 table 198 filter lengths exceed {DECORRELATOR_MAX_LENGTH}")
    coefficients = []
    titles = [f"Table {199 + region}: Coefficients a[i] for region k{region}" for region in range(3)]
    for region, (title, end_title) in enumerate(zip(titles, [*titles[1:], "5.7.7.4.3 Transient ducker"])):
        start = text.find(title)
        end = text.find(end_title, start)
        if start < 0 or end < 0:
            fail(f"cannot locate table {199 + region} in Part 1")
        body = text[start:end]
        if not re.search(r"^i %s\s*$" % " ".join(DECORRELATORS), body, re.M):
            fail(f"Part 1 table {199 + region} should list {', '.join(DECORRELATORS)} in order")
        rows = re.findall(r"^(\d) (-?\d,\d{4}) (-?\d,\d{4}) (-?\d,\d{4})\s*$", body, re.M)
        length = bounds[region][3]
        if [int(index) for index, *_ in rows] != list(range(length + 1)):
            fail(f"Part 1 table {199 + region} should list a[0] to a[{length}]")
        columns = [[float(Fraction(row[1 + d].replace(",", "."))) for row in rows] for d in range(len(DECORRELATORS))]
        if any(column[0] != 1.0 for column in columns):
            fail(f"Part 1 table {199 + region} should start every filter with a[0] = 1")
        coefficients.append([column + [0.0] * (DECORRELATOR_MAX_LENGTH + 1 - len(column)) for column in columns])
    return [(first, delay, length) for first, _, delay, length in bounds], coefficients


def parse_panner_targets(text: str, number: int, speakers: tuple[str, ...]) -> dict[str, tuple[float, ...]]:
    """核对扬声器序号和缩写。独立 LFE 没有声像目标。"""
    start = text.find(f"Table A.{number}:")
    end = text.find(f"Table A.{number + 1}:", start)
    if start < 0 or end < 0:
        fail(f"cannot locate table A.{number} in TS 103 448")
    table = text[start:end]
    coordinate = r"(\d(?:,\d+)?)"
    rows = re.findall(r"^(\d+) [A-Za-z ]+? (\w+) [MU][+-]\d{3} %s %s %s\s*$" % ((coordinate,) * 3), table, re.M)
    if [(int(index), name) for index, name, *_ in rows] != list(enumerate(speakers)):
        fail(f"TS 103 448 table A.{number} lists {rows}, expected {speakers} in order")
    if not re.search(r"^LFE LFE1 N/A N/A N/A\s*$", table, re.M):
        fail(f"TS 103 448 table A.{number} should leave the LFE without a panner target")
    targets = {name: tuple(float(v.replace(",", ".")) for v in values) for _, name, *values in rows}
    if not all(0 <= v <= 1 for xyz in targets.values() for v in xyz) or len(set(targets.values())) != len(speakers):
        fail(f"invalid or duplicate target in table A.{number}")
    return targets


def check_ducking_bands(text, bands):
    """Part 1 表 197 的 15 带分组参与伪代码 112–113。只有完全一致时才复用 Part 2 的分带。"""
    table = text.partition("Table 197:")[2].partition("5.7.7.3")[0]
    found = []
    for start, stop, band in re.findall(r"^(\d+)(?: - (\d+))? (\d+) \d+ \d+ \d+\s*$", table, re.M):
        if int(start) != len(found):
            fail("Part 1 table 197 has an unexpected subband range")
        found.extend([int(band)] * (int(stop or start) - int(start) + 1))
    if found != list(bands):
        fail("Part 1 table 197 and Part 2 table 28 differ for 15 bands")


def noise_samples(source):
    """Part 1 D.2：用于实际候选的高频能量估计，仅从哈希核对过的本地附件读取。"""
    match = re.search(r"\bconst\s+float\s+ASPX_NOISE\[512\]\[2\]\s*=\s*\{(.*?)\}\s*;", source, re.S)
    if not match:
        fail("cannot locate ASPX_NOISE")
    body = match.group(1)
    number = r"([-+]?\d+(?:\.\d*)?(?:[eE][-+]?\d+)?)"
    row = rf"\{{\s*{number}\s*,\s*{number}\s*\}}"
    data = [(float(x), float(y)) for x, y in re.findall(row, body)]
    if (len(data) != 512 or re.sub(row, "", body).strip(", \t\r\n")
            or any(abs(x*x + y*y - 1) > 0.00001 for x, y in data)):
        fail("invalid ASPX_NOISE shape or magnitude")
    return data


def build_ajoc_tables(spec_dir: Path) -> tuple[str, list[tuple[str, str]]]:
    documents = load_documents(spec_dir)
    pdf = verified_bytes(spec_dir, documents, PART2_PDF)
    attachment = verified_bytes(spec_dir, documents, PART2_ATTACHMENT)
    renderer = verified_bytes(spec_dir, documents, OAR_PDF)
    part1 = verified_bytes(spec_dir, documents, PART1_PDF)
    sources = [
        (document_id, documents[document_id]["sha256"])
        for document_id in (PART2_PDF, PART2_ATTACHMENT, OAR_PDF, PART1_PDF)
    ]

    # get_ajoc_hcb() 按 AJOC_HCB_<data_type>_<quant_mode>_<hcb_type> 取码本（`TS103190-2:v1.3.1:6.3.6.5.2` 伪代码 27）。
    keys = [(kind, quant, hcb) for kind, quant in AJOC_LEVELS for hcb in AJOC_HCB_TYPES]
    names = [f"AJOC_HCB_{kind}_{quant}_{hcb}" for kind, quant, hcb in keys]
    with zipfile.ZipFile(io.BytesIO(attachment)) as archive:
        source = archive.read(PART2_C_FILE).decode("ascii")
    arrays = parse_c_arrays(source, {f"{name}_{part}" for name in names for part in ("LEN", "CW")}, PART2_C_FILE)

    mapping_page, *rest = page_texts(pdf, (PAGE_PART2_TABLE_28, *PAGES_PART2_TABLE_30, PAGE_PART2_TABLE_78, *PAGES_PART2_ANNEX_A11))
    fine_pages, (band_page, *annex_pages) = rest[: len(PAGES_PART2_TABLE_30)], rest[len(PAGES_PART2_TABLE_30) :]
    band_counts = parse_ajoc_band_counts(band_page)
    band_mapping = parse_ajoc_band_mapping(mapping_page, band_counts)
    check_ducking_bands(page_texts(part1, (233,))[0], band_mapping[band_counts.index(15)])
    fine_dry = parse_ajoc_levels("\n".join(fine_pages), "DRY", "FINE")
    coarse_dry = parse_ajoc_levels("\n".join(page_texts(pdf, PAGES_PART2_TABLE_29)), "DRY", "COARSE")
    wet_pages = "\n".join(page_texts(pdf, PAGES_PART2_TABLES_31_32))
    wet = [parse_ajoc_levels(wet_pages, "WET", quant) for quant in ("FINE", "COARSE")]
    decorrelators = parse_decorrelators("\n".join(page_texts(part1, PAGES_PART1_TABLES_198_201)))
    oar = "\n".join(page_texts(renderer, PAGES_OAR_TARGETS))
    layouts = {n: parse_panner_targets(oar, n, names) for n, names in OAR_LAYOUTS.items()}
    annex = "\n".join(annex_pages)
    if "A-JOC Huffman codebook tables" not in annex:
        fail(f"page {PAGES_PART2_ANNEX_A11[0]} of {PART2_PDF} is not clause A.1.1")
    parameters, tables = parse_ajoc_parameters(annex)
    if sorted(parameters) != sorted(names) or sorted(tables) != sorted(names):
        fail(f"clause A.1.1 lists {sorted(parameters)}, expected {sorted(names)}")

    codebooks = []
    for (kind, quant, hcb), name in zip(keys, names):
        lengths, codes = arrays[f"{name}_LEN"], arrays[f"{name}_CW"]
        declared = parameters[name].get("codebook_length")
        offset = parameters[name].get("cb_off")
        if declared != len(lengths) or len(codes) != len(lengths):
            fail(f"{name}: table A.{tables[name]} gives {declared} entries, {PART2_C_FILE} gives {len(lengths)} and {len(codes)}")
        # F0 与 DF 的码字序号就是量化索引或其取模差，DT 的序号是带符号的时间差加 cb_off（伪代码 16、4.3.10.8.3）。
        levels = AJOC_LEVELS[(kind, quant)]
        expected = (levels, 0) if hcb in ("F0", "DF") else (2 * levels - 1, levels - 1)
        if (len(lengths), offset) != expected:
            fail(f"{name}: {len(lengths)} entries and cb_off {offset} do not fit {levels} quantization levels")
        check_prefix_code(name, lengths, codes)
        codebooks.append((name, tables[name], offset, lengths, codes))
    levels = (fine_dry, coarse_dry, *wet)
    return render_ajoc(sources, codebooks, band_counts, band_mapping, levels, decorrelators, layouts), sources


def render_ajoc(sources, codebooks, band_counts, band_mapping, levels, decorrelators, layouts) -> str:
    fine_dry, coarse_dry, fine_wet, coarse_wet = levels
    regions, coefficients = decorrelators
    lines = [
        "// @generated by tools/gen_spec_tables.py. Do not edit and do not commit (AGENTS.md, ADR-0003 item 10).",
    ]
    lines += [f"// {document_id} sha256 {digest}" for document_id, digest in sources]
    lines += [
        "",
        "/// 生成码表所用规范文件的 MANIFEST 标识与 SHA-256，供测试核对 MANIFEST。",
        "#[cfg(test)]",
        f"pub(crate) const SOURCES: [(&str, &str); {len(sources)}] = [",
    ]
    lines += [f'    ("{document_id}", "{digest}"),' for document_id, digest in sources]
    lines += [
        "];",
        "",
        "/// 各 ajoc_num_bands_code 对应的参数带数（`TS103190-2:v1.3.1:6.3.6.2.3` 表 78）。",
        f"pub(crate) const AJOC_NUM_BANDS: [usize; {len(band_counts)}] = {band_counts};",
        "",
        "/// 按 ajoc_num_bands_code 排列，各 QMF 子带所属的参数带（`TS103190-2:v1.3.1:5.7.3.1` 表 28）。",
        f"pub(crate) const AJOC_SUBBAND_BANDS: [[u8; {QMF_SUBBANDS}]; {len(band_mapping)}] = [",
    ]
    lines += [f"    {column}," for column in band_mapping]
    lines += [
        "];",
        "",
        "/// 细量化 dry 索引 0–100 的反量化值 `mtx_dry_dq`（`TS103190-2:v1.3.1:5.7.3.3` 表 30）。",
        f"/// 取 (q − 50) × {FINE_DRY_STEP.numerator}/{FINE_DRY_STEP.denominator} 的精确值，印刷值逐项在其末位的半个单位之内。",
        f"pub(crate) const AJOC_DRY_FINE_LEVELS: [f64; {len(fine_dry)}] = [",
    ]
    lines += [f"    {value!r}," for value in fine_dry]
    lines += [
        "];",
        "",
        "/// 粗量化 dry 索引 0–50 的反量化值（`TS103190-2:v1.3.1:5.7.3.3` 表 29），供测试核对粗量化取级（ADR-0013 第 2 条）。",
        f"/// 取 (q − 25) × {COARSE_DRY_STEP.numerator}/{COARSE_DRY_STEP.denominator} 的精确值，印刷值逐项在其末位的半个单位之内。",
        "#[cfg(test)]",
        f"pub(crate) const AJOC_DRY_COARSE_LEVELS: [f64; {len(coarse_dry)}] = [",
    ]
    lines += [f"    {value!r}," for value in coarse_dry]
    lines += [
        "];",
        "",
        "/// 细量化 wet 索引 0–40 的反量化值 `mtx_wet_dq`（`TS103190-2:v1.3.1:5.7.3.3` 表 32）。",
        f"/// 取 (q − 20) × {FINE_DRY_STEP.numerator}/{FINE_DRY_STEP.denominator} 的精确值，印刷值逐项在其末位的半个单位之内。",
        f"pub(crate) const AJOC_WET_FINE_LEVELS: [f64; {len(fine_wet)}] = [",
    ]
    lines += [f"    {value!r}," for value in fine_wet]
    lines += [
        "];",
        "",
        "/// 粗量化 wet 索引 0–20 的反量化值（`TS103190-2:v1.3.1:5.7.3.3` 表 31），供测试核对粗量化取级（ADR-0015）。",
        f"/// 取 (q − 10) × {COARSE_DRY_STEP.numerator}/{COARSE_DRY_STEP.denominator} 的精确值，印刷值逐项在其末位的半个单位之内。",
        "#[cfg(test)]",
        f"pub(crate) const AJOC_WET_COARSE_LEVELS: [f64; {len(coarse_wet)}] = [",
    ]
    lines += [f"    {value!r}," for value in coarse_wet]
    lines += [
        "];",
        "",
        "/// 去相关器三个子带区域的首个 QMF 子带、延迟（QMF 时隙）与滤波器长度（`TS103190-1:v1.4.1:5.7.7.4.1` 表 198）。",
        f"pub(crate) const DECORRELATOR_REGIONS: [(u8, u8, u8); {len(regions)}] = {regions};".replace("[(", "[(").replace(")]", ")]"),
        "",
        "/// 按区域排列的 D0、D1、D2 系数 `a[0]`–`a[滤波器长度]`，其后补 0（`TS103190-1:v1.4.1:5.7.7.4.2` 表 199–201）。",
        f"pub(crate) const DECORRELATOR_COEFFICIENTS: [[[f64; {DECORRELATOR_MAX_LENGTH + 1}]; {len(DECORRELATORS)}]; {len(coefficients)}] = [",
    ]
    for region in coefficients:
        lines.append("    [")
        lines += [f"        [{', '.join(repr(value) for value in column)}]," for column in region]
        lines.append("    ],")
    lines.append("];")
    for number, speakers in OAR_LAYOUTS.items():
        targets = layouts[number]
        order = FRONT + ("Lss", "Rss") + TOP + ("Lb", "Rb") if number == 5 else speakers
        lines += [
            "",
            f"/// 声像目标，按核心列序 {'、'.join(order)}（TS103448:v1.1.1 表 A.{number}）。",
            f"pub(crate) const PANNER_TARGETS_{len(order)}_0: [[f64; 3]; {len(order)}] = [",
        ]
        lines += [f"    [{', '.join(repr(value) for value in targets[key])}]," for key in order]
        lines.append("];")
    for name, table, offset, lengths, codes in codebooks:
        lines += [
            "",
            f"/// `{name}`（`TS103190-2:v1.3.1` 表 A.{table}）。",
            f"pub(crate) const {name}: AjocCodebook = AjocCodebook {{",
            f"    offset: {offset},",
            f"    codes: &{render_codes(lengths, codes)},".replace("\n", "\n    "),
            "};",
        ]
    lines.append("")
    return "\n".join(lines)


def build_aspx_tables(spec_dir: Path) -> tuple[str, list[tuple[str, str]]]:
    documents = load_documents(spec_dir)
    pdf = verified_bytes(spec_dir, documents, PART1_PDF)
    attachment = verified_bytes(spec_dir, documents, PART1_ATTACHMENT)
    sources = [(PART1_PDF, documents[PART1_PDF]["sha256"]), (PART1_ATTACHMENT, documents[PART1_ATTACHMENT]["sha256"])]
    with zipfile.ZipFile(io.BytesIO(attachment)) as archive:
        source = archive.read(C_FILE).decode("ascii")
    arrays = parse_c_arrays(source, {f"{name}_{part}" for name in ASPX_CODEBOOKS for part in ("LEN", "CW")})
    text = "\n".join(page_texts(pdf, PAGES_ASPX_CODEBOOKS))
    parameters: dict[str, dict[str, int]] = {}
    current = None
    for line in text.splitlines():
        line = line.strip()
        if match := re.fullmatch(r"Codebook name\s+(\w+)", line):
            current = parameters.setdefault(match.group(1), {}) if match.group(1).startswith("ASPX_HCB_") else None
        elif match := re.fullmatch(r"(codebook_length|cb_off)\s+(\d+)", line):
            if current is not None:
                current[match.group(1)] = int(match.group(2))
    tables = {name: int(number) for number, name in re.findall(r"Table A\.(\d+): A-SPX Huffman codebook (ASPX_HCB_\w+)", text)}
    codebooks = []
    for name in ASPX_CODEBOOKS:
        if name not in parameters or name not in tables:
            fail(f"pages {PAGES_ASPX_CODEBOOKS} of {PART1_PDF} do not list {name}")
        lengths, codes = arrays[f"{name}_LEN"], arrays[f"{name}_CW"]
        declared = parameters[name].get("codebook_length")
        if declared != len(lengths) or len(codes) != len(lengths):
            fail(f"{name}: table A.{tables[name]} gives {declared} entries, {C_FILE} gives {len(lengths)} and {len(codes)}")
        # F0 码本由 huff_decode() 直接给出码字序号，没有 cb_off（`TS103190-1:v1.4.1:4.2.12.9`）。
        if "cb_off" in parameters[name]:
            fail(f"{name}: an F0 codebook should not declare cb_off")
        check_prefix_code(name, lengths, codes)
        codebooks.append((name, tables[name], lengths, codes))
    return render_aspx(sources, codebooks, noise_samples(source)), sources


def render_aspx(sources, codebooks, noise) -> str:
    lines = [
        "// @generated by tools/gen_spec_tables.py. Do not edit and do not commit (AGENTS.md, ADR-0003 item 10).",
    ]
    lines += [f"// {document_id} sha256 {digest}" for document_id, digest in sources]
    lines += [
        "",
        "/// 生成码表所用规范文件的 MANIFEST 标识与 SHA-256，供测试核对 MANIFEST。",
        "#[cfg(test)]",
        f"pub(crate) const SOURCES: [(&str, &str); {len(sources)}] = [",
    ]
    lines += [f'    ("{document_id}", "{digest}"),' for document_id, digest in sources]
    lines.append("];")
    lines += [
        "",
        "/// ASPX_NOISE（TS103190-1:v1.4.1 表 D.2），仅在双表评分路径使用。",
        '#[cfg(feature = "spec-tables")]',
        "pub(crate) const ASPX_NOISE: [[f64; 2]; 512] = [",
    ]
    lines += [f"    [{x!r}, {y!r}]," for x, y in noise]
    lines.append("];")
    for name, table, lengths, codes in codebooks:
        lines += [
            "",
            f"/// `{name}` 按码字序号排列的（码长, 码字）（`TS103190-1:v1.4.1` 表 A.{table}）。",
            f"pub(crate) const {name}: [(u8, u32); {len(lengths)}] = {render_codes(lengths, codes)};",
        ]
    lines.append("")
    return "\n".join(lines)


def main() -> None:
    root = Path(__file__).resolve().parent.parent
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--spec-dir", type=Path, default=root / "spec")
    parser.add_argument("--tables", choices=("asf", "ajoc", "all"), default="asf", help="选择要生成的码表（缺省 asf）")
    target_dir = Path(os.environ.get("CARGO_TARGET_DIR") or root / "target")
    parser.add_argument("--out", type=Path, default=target_dir / "spec-tables")
    args = parser.parse_args()

    outputs = []
    if args.tables in ("asf", "all"):
        outputs.append((OUTPUT_NAME, "spec-tables", *build_tables(args.spec_dir)))
    if args.tables in ("ajoc", "all"):
        outputs.append((AJOC_OUTPUT_NAME, "ajoc-tables", *build_ajoc_tables(args.spec_dir)))
        outputs.append((ASPX_OUTPUT_NAME, "ajoc-tables", *build_aspx_tables(args.spec_dir)))
    args.out.mkdir(parents=True, exist_ok=True)
    for name, _, source, sources in outputs:
        output = args.out / name
        output.write_text(source, encoding="utf-8")
        print(f"wrote {output}")
        for document_id, digest in sources:
            print(f"  {document_id} sha256 {digest}")
    features = ",".join(dict.fromkeys(feature for _, feature, _, _ in outputs))
    print(f'build with: MACINENCODE_SPEC_TABLES="{args.out.resolve()}" cargo test --locked --workspace --features {features}')


if __name__ == "__main__":
    main()
