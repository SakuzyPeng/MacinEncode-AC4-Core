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
  codebook_length 与 cb_off，表 78 提供参数带数映射，共同生成 ajoc_tables.rs。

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
PAGE_PART2_TABLE_78 = 175
PAGES_PART2_ANNEX_A11 = (209, 210)

# 伪代码 16 的量化等级数：dry 粗量化 51、细量化 101，wet 粗量化 21、细量化 41（`TS103190-2:v1.3.1:5.7.3.2`）。
AJOC_LEVELS = {("DRY", "COARSE"): 51, ("DRY", "FINE"): 101, ("WET", "COARSE"): 21, ("WET", "FINE"): 41}
AJOC_HCB_TYPES = ("F0", "DF", "DT")

AJOC_OUTPUT_NAME = "ajoc_tables.rs"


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


def build_ajoc_tables(spec_dir: Path) -> tuple[str, list[tuple[str, str]]]:
    documents = load_documents(spec_dir)
    pdf = verified_bytes(spec_dir, documents, PART2_PDF)
    attachment = verified_bytes(spec_dir, documents, PART2_ATTACHMENT)
    sources = [(PART2_PDF, documents[PART2_PDF]["sha256"]), (PART2_ATTACHMENT, documents[PART2_ATTACHMENT]["sha256"])]

    # get_ajoc_hcb() 按 AJOC_HCB_<data_type>_<quant_mode>_<hcb_type> 取码本（`TS103190-2:v1.3.1:6.3.6.5.2` 伪代码 27）。
    keys = [(kind, quant, hcb) for kind, quant in AJOC_LEVELS for hcb in AJOC_HCB_TYPES]
    names = [f"AJOC_HCB_{kind}_{quant}_{hcb}" for kind, quant, hcb in keys]
    with zipfile.ZipFile(io.BytesIO(attachment)) as archive:
        source = archive.read(PART2_C_FILE).decode("ascii")
    arrays = parse_c_arrays(source, {f"{name}_{part}" for name in names for part in ("LEN", "CW")}, PART2_C_FILE)

    band_page, *annex_pages = page_texts(pdf, (PAGE_PART2_TABLE_78, *PAGES_PART2_ANNEX_A11))
    band_counts = parse_ajoc_band_counts(band_page)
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
    return render_ajoc(sources, codebooks, band_counts), sources


def render_ajoc(sources, codebooks, band_counts) -> str:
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
    ]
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
    args.out.mkdir(parents=True, exist_ok=True)
    for name, _, source, sources in outputs:
        output = args.out / name
        output.write_text(source, encoding="utf-8")
        print(f"wrote {output}")
        for document_id, digest in sources:
            print(f"  {document_id} sha256 {digest}")
    features = ",".join(feature for _, feature, _, _ in outputs)
    print(f'build with: MACINENCODE_SPEC_TABLES="{args.out.resolve()}" cargo test --locked --workspace --features {features}')


if __name__ == "__main__":
    main()
