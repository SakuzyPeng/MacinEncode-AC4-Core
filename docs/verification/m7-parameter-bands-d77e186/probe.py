"""ADR-0012 的参数带数探针。脚本只用 Python 标准库，measure 另用 Git、tar 和 Rust。

    python3 probe.py measure INPUTS OUT   # INPUTS 由 ../m6-rate-probe-1cd980e/probe.py prepare 生成
    python3 probe.py check RECORDS        # 将 measure 写出的 records.json 与登记值逐项比较

measure 从 d77e186 导出源码到临时目录，应用 bands.patch，以 release 运行 parameter_bands.rs。
24 条记录写入 OUT/records.json，AC41 与 MP4 写入 OUT，随后与 results.json 的 records 逐项比较。
复用仓库已有的 Cargo 构建目录和本地码表；补丁另设库名，不覆盖正式库的构建产物。
"""

import argparse
import hashlib
import json
import os
import re
import subprocess
from pathlib import Path
from tempfile import TemporaryDirectory

HERE = Path(__file__).resolve().parent
ENCODER_COMMIT = "d77e186d8539e1c94d071640c0eb18e92f7368a0"
M6_RESULTS = HERE.parent / "m6-rate-probe-1cd980e" / "results.json"
RECORD = re.compile(r"M7 (\{.*\})")


def check_inputs(inputs):
    """场景文件和一路粉噪须与 M6 探针登记的输入相同。"""
    registered = json.loads(M6_RESULTS.read_text(encoding="utf-8"))["inputs"]
    expected = dict(registered["scene_sha256"], **{"pink-1.wav": registered["pink-1.wav"]})
    for name in ("noise5.txt", "noise15.txt", "pink-1.wav"):
        if hashlib.sha256((inputs / name).read_bytes()).hexdigest() != expected[name]:
            raise ValueError(f"{inputs / name} 与 M6 探针登记的输入不同")


def compare(records):
    registered = json.loads((HERE / "results.json").read_text(encoding="utf-8"))["records"]
    if records != registered:
        keys = lambda rs: {(r["scene"], r["kbps"], r["bands"]): r for r in rs}
        found, expected = keys(records), keys(registered)
        diff = sorted(k for k in found.keys() | expected.keys() if found.get(k) != expected.get(k))
        raise ValueError(f"与登记值不同的组合：{diff}")
    print(f"{len(records)} 条记录与登记值相同")


def measure(inputs, out):
    check_inputs(inputs)
    repo = HERE.parents[2]
    metadata = subprocess.check_output(
        ["cargo", "metadata", "--locked", "--no-deps", "--format-version", "1"], cwd=repo,
    )
    target = Path(json.loads(metadata)["target_directory"])
    tables = Path(os.environ.get("MACINENCODE_SPEC_TABLES", target / "spec-tables")).resolve()
    if not all((tables / name).is_file() for name in ("asf_tables.rs", "aspx_tables.rs", "ajoc_tables.rs")):
        raise ValueError("请先按 README 生成全部码表")
    out.mkdir(parents=True, exist_ok=False)
    env = dict(os.environ, CARGO_TARGET_DIR=str(target), MACINENCODE_SPEC_TABLES=str(tables),
               M7_PROBE_SOURCE=str(HERE / "parameter_bands.rs"), M7_INPUTS=str(inputs.resolve()),
               M7_OUTPUT=str(out.resolve()))
    with TemporaryDirectory(prefix="m7-parameter-bands-") as scratch:
        archive = subprocess.check_output(
            ["git", "archive", ENCODER_COMMIT, "Cargo.toml", "Cargo.lock", "rust-toolchain.toml",
             "crates", "spec/MANIFEST.json"], cwd=repo,
        )
        subprocess.run(["tar", "-xf", "-"], input=archive, cwd=scratch, check=True)
        subprocess.run(["git", "apply", HERE / "bands.patch"], cwd=scratch,
                       env=dict(env, GIT_CEILING_DIRECTORIES=str(Path(scratch).parent)), check=True)
        run = subprocess.run(["cargo", "test", "--locked", "--release", "--all-features", "--lib",
                              "m7_probe_", "--", "--nocapture", "--test-threads=1"],
                             cwd=scratch, env=env, check=True, capture_output=True, text=True)
    records = [json.loads(match) for match in RECORD.findall(run.stdout)]
    if len(records) != 24:
        raise ValueError(f"应有 24 条记录，实得 {len(records)} 条")
    (out / "records.json").write_text(json.dumps(records, ensure_ascii=False, indent=1) + "\n", encoding="utf-8")
    compare(records)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = parser.add_subparsers(dest="command", required=True)
    m = sub.add_parser("measure")
    m.add_argument("inputs", type=Path)
    m.add_argument("out", type=Path)
    c = sub.add_parser("check")
    c.add_argument("records", type=Path)
    args = parser.parse_args()
    if args.command == "measure":
        measure(args.inputs, args.out)
    else:
        compare(json.loads(args.records.read_text(encoding="utf-8")))


if __name__ == "__main__":
    main()
