#!/usr/bin/env python3
"""生成码表，构建当前机器能执行的macinencode 命令行程序，核对输出后打包。"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import re
import shutil
import struct
import subprocess
import sys
import tarfile
import wave
import zipfile
from pathlib import Path
from tempfile import TemporaryDirectory
from urllib.parse import urljoin

from gen_spec_tables import load_documents

ROOT = Path(__file__).resolve().parents[1]
CASES = {
    "mono": ["mono.wav"],
    "object": ["scene.txt"],
    "five-one": ["mix.wav"],
    "ajoc": ["--core-channels", "7", "--aspx", "--cbr", "256", "scene.txt"],
}

# a18f17b，Rust 1.98.0，macOS arm64。只固定输出字节，音质另行验收。
EXPECTED = {
    "mono.ac4": "6f24073233a63b677ba43a8a46725f64ac03b14aaf13e3a96cff193c12746ef2",
    "mono.mp4": "447fc3ce0e50123c85533d570ae018e02ecd8bc405306ac020ee67c6ddcbe3b9",
    "object.ac4": "2b42d00dbcc46d86b41aba70e8f93c388798c948c7ea27b11135fe045c1cb497",
    "object.mp4": "1a8125928e587e6b8e87d9978f763c64100a4ad582bd846df456a09dca4f2b5c",
    "five-one.ac4": "561101c077918e1070fabedb0fe6f844fcd4daa3bcd870457c62c8d49249c56e",
    "five-one.mp4": "a7f639ea50d370c0d0bf9a54b1fc0612b25e080f873a5489f44f203045515415",
    "ajoc.ac4": "829e3811c8a8cf851714f91de430de158ff2c604e45d4a63dc7e2c405e9f4a1b",
    "ajoc.mp4": "4f303e81eb1bbf065217f53daec7b85eefa58b917e302b87ba513a22a049ee18",
}


def generate_tables(output: Path, fetch: bool) -> None:
    spec = ROOT / "spec"
    with TemporaryDirectory() as tmp:
        if fetch:
            # 每次独立取回，避免覆盖本地规范文件。生成器在解析前核对长度与 SHA-256。
            spec = Path(tmp)
            shutil.copyfile(ROOT / "spec/MANIFEST.json", spec / "MANIFEST.json")
            for doc in load_documents(spec).values():
                name, url = doc["file"], doc["url"]
                if not re.fullmatch(r"ts_[a-z0-9]+\.(pdf|zip)", name) or not url.startswith(
                    "https://www.etsi.org/deliver/"
                ):
                    raise ValueError(f"unexpected specification source: {name} {url}")
                subprocess.run(
                    [
                        "curl",
                        "--fail",
                        "--silent",
                        "--show-error",
                        "--location",
                        "--proto",
                        "=https",
                        "--proto-redir",
                        "=https",
                        "--retry",
                        "4",
                        "--retry-all-errors",
                        "--connect-timeout",
                        "15",
                        "--max-time",
                        "90",
                        "--output",
                        spec / name,
                        url,
                    ],
                    check=True,
                )
        subprocess.run(
            [
                sys.executable,
                ROOT / "tools/gen_spec_tables.py",
                "--tables",
                "all",
                "--spec-dir",
                spec,
                "--out",
                output,
            ],
            check=True,
        )


def write_wave(path: Path, periods: list[int]) -> None:
    """整数三角波避免跨平台浮点差异，周期 0 表示静音声道。"""
    frame = struct.Struct(f"<{len(periods)}h")
    pcm = bytearray()
    for n in range(8448):
        pcm.extend(frame.pack(*(0 if not p else (abs(n % p - p // 2) - p // 4) * 256 for p in periods)))
    with wave.open(str(path), "wb") as stream:
        stream.setparams((len(periods), 2, 48_000, 0, "NONE", ""))
        stream.writeframes(pcm)


def smoke_test(binary: Path, work: Path) -> dict[str, str]:
    write_wave(work / "mono.wav", [64])
    write_wave(work / "other.wav", [48])
    write_wave(work / "mix.wav", [64, 48, 80, 0, 32, 96])
    scene = "object mono.wav\nposition -1 1 0\nobject other.wav\nposition 1 1 0\n"
    (work / "scene.txt").write_text(scene, encoding="utf-8")
    hashes = {}
    for name, args in CASES.items():
        out = work / name
        out.mkdir()
        subprocess.run([binary, name, *args, out], cwd=work, check=True)
        for ext in ("ac4", "mp4"):
            file = out / f"{Path(args[-1]).stem}.{ext}"
            hashes[f"{name}.{ext}"] = hashlib.sha256(file.read_bytes()).hexdigest()
    if hashes != EXPECTED:
        for key in sorted(hashes.keys() | EXPECTED.keys()):
            if hashes.get(key) != EXPECTED.get(key):
                print(f"{key}: {hashes.get(key)} (expected {EXPECTED.get(key)})", file=sys.stderr)
        raise SystemExit("encoder output differs from baseline")
    return hashes


def write_guide(path: Path, repository: str, commit: str) -> None:
    # 压缩包只带使用指南，指向其他文档的相对链接改为同一提交的链接。
    base = f"{repository}/blob/{commit}/docs/"
    text = (ROOT / "docs/CLI_USAGE.md").read_text(encoding="utf-8")
    text = re.sub(r"\]\(([^#)][^)]*)\)", lambda m: f"]({urljoin(base, m[1])})", text)
    path.write_text(text, encoding="utf-8")


def write_notices(path: Path, metadata: dict) -> None:
    """沿 CLI 的普通依赖收集许可证，不收录测试工具和编译脚本。"""
    packages = {p["id"]: p for p in metadata["packages"]}
    nodes = {n["id"]: n for n in metadata["resolve"]["nodes"]}
    pending = [p["id"] for p in packages.values() if p["name"] == "macinencode-ac4-cli"]
    visited = set()
    texts = []
    while pending:
        key = pending.pop()
        if key in visited:
            continue
        visited.add(key)
        pkg = packages[key]
        if any("proc-macro" in t["kind"] for t in pkg["targets"]):
            continue
        for dep in nodes[key]["deps"]:
            if any(kind["kind"] is None for kind in dep["dep_kinds"]):
                pending.append(dep["pkg"])
        if key in metadata["workspace_members"]:
            continue
        root = Path(pkg["manifest_path"]).parent
        if pkg["name"].startswith("macincluster-"):
            root = root.parent.parent
        files = sorted(root.glob("LICENSE*"))
        if pkg["name"] == "saphyr-parser":
            files.extend(sorted((root / ".licenses").glob("*-MIT")))
        if not files:
            raise ValueError(f"missing license for {key}")
        texts.append(
            f"{pkg['name']} {pkg['version']}\n" + "\n".join(f.read_text(encoding="utf-8") for f in files)
        )
    path.write_text("\n\n".join(sorted(texts)), encoding="utf-8")


def package(files: dict[str, Path], name: str, output: Path) -> None:
    output.mkdir(parents=True, exist_ok=True)
    if os.name == "nt":
        archive = output / f"{name}.zip"
        with zipfile.ZipFile(archive, "w", zipfile.ZIP_DEFLATED) as bundle:
            for entry, source in files.items():
                bundle.write(source, f"{name}/{entry}")
    else:
        archive = output / f"{name}.tar.gz"
        with tarfile.open(archive, "w:gz", dereference=True) as bundle:
            for entry, source in files.items():
                bundle.add(source, arcname=f"{name}/{entry}", recursive=False)
    digest = hashlib.sha256(archive.read_bytes()).hexdigest()
    checksum = output / f"{archive.name}.sha256"
    checksum.write_bytes(f"{digest}  {archive.name}\n".encode("ascii"))
    print(f"{archive}  sha256 {digest}")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--target", help="Rust target triple, defaults to the host")
    parser.add_argument(
        "--fetch-specs", action="store_true", help="use temporary ETSI downloads instead of spec/"
    )
    parser.add_argument(
        "--check", action="store_true", help="run all-feature Clippy and tests before packaging"
    )
    parser.add_argument("--output-dir", type=Path, default=ROOT / "artifacts/build")
    args = parser.parse_args()
    output = args.output_dir.resolve()
    os.chdir(ROOT)

    rustc = subprocess.check_output(["rustc", "-vV"], text=True)
    host = next(line.split()[1] for line in rustc.splitlines() if line.startswith("host:"))
    target = args.target or os.environ.get("CARGO_BUILD_TARGET") or host
    if not re.fullmatch(r"[\w.-]+", target):
        parser.error("expected a Rust target triple")
    target_args = ["--target", target] if args.target else []
    commit = subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip()
    metadata = json.loads(
        subprocess.check_output(
            [
                "cargo",
                "metadata",
                "--locked",
                "--all-features",
                "--format-version",
                "1",
                "--filter-platform",
                target,
            ]
        )
    )
    packages = {pkg["name"]: pkg for pkg in metadata["packages"]}
    core = packages["macinencode-ac4-core"]
    version = core["version"]
    tables = Path(metadata["target_directory"]) / "spec-tables"
    generate_tables(tables, args.fetch_specs)
    os.environ["MACINENCODE_SPEC_TABLES"] = str(tables)

    common = ["--locked", "--workspace", "--all-features", *target_args]
    if args.check:
        subprocess.run(["cargo", "clippy", *common, "--all-targets", "--", "-D", "warnings"], check=True)
        subprocess.run(["cargo", "test", *common, "--release"], check=True)
    else:
        subprocess.run(["cargo", "test", *common, "--release", "--test", "adm"], check=True)
    # 从本次 Cargo 输出中定位程序，避免打包其他平台的旧产物。
    messages = subprocess.check_output(
        [
            "cargo",
            "build",
            *common,
            "--release",
            "--bin",
            "macinencode",
            "--message-format=json-render-diagnostics",
        ]
    )
    (binary,) = (
        Path(item["executable"])
        for item in map(json.loads, messages.splitlines())
        if item["reason"] == "compiler-artifact"
        and item["executable"]
        and item["target"]["name"] == "macinencode"
        and "bin" in item["target"]["kind"]
    )
    with TemporaryDirectory() as tmp:
        work = Path(tmp).resolve()
        hashes = smoke_test(binary, work)
        notices = work / "THIRD-PARTY.txt"
        write_notices(notices, metadata)
        write_guide(work / "CLI_USAGE.md", core["repository"], commit)
        record = work / "BUILD.json"
        info = {
            "version": version,
            "commit": commit,
            "target": target,
            "rustc": rustc.splitlines()[0],
            "cluster": packages["macincluster-audio-core"]["source"],
            "macin-atmos": packages["macin-atmos"]["version"],
            "smoke_sha256": hashes,
        }
        record.write_text(json.dumps(info, indent=2) + "\n", encoding="utf-8")
        files = {
            "LICENSE": ROOT / "LICENSE",
            notices.name: notices,
            "CLI_USAGE.md": work / "CLI_USAGE.md",
            "BUILD.json": record,
            binary.name: binary,
        }
        package(files, f"MacinEncode-AC4-v{version}-{commit[:10]}-{target}", output)


if __name__ == "__main__":
    main()
