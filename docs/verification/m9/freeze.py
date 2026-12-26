"""在读取保留节目之前登记提交、工具、参数表和用来判定是否合格的规则。"""

import argparse
import platform
import subprocess
import sys
from pathlib import Path

import numpy
import pypdf
import scipy
import soundfile
from audit import ROOT, save, sha
from programs import COUNTS, MODES, RATES, SWITCHES, WIDTHS, profiles
from selection import HERE, LIMITS


def command(*args):
    return subprocess.check_output(args, stderr=subprocess.STDOUT, text=True).strip().splitlines()[0]


def main():
    p = argparse.ArgumentParser(description=__doc__)
    for name in ("encoder", "linux_bin", "probe", "cold", "fields", "output"):
        p.add_argument(name, type=lambda x: Path(x).resolve())
    a = p.parse_args()
    assert Path.cwd() == ROOT
    commit = command("git", "rev-parse", "HEAD")
    subprocess.run(
        [
            "git",
            "diff",
            "--quiet",
            "HEAD",
            "--",
            "crates",
            "tools",
            "Cargo.toml",
            "Cargo.lock",
            "docs/verification/m9",
        ],
        check=True,
    )
    checked = subprocess.check_output(
        ["git", "ls-files", "crates", "tools/gen_spec_tables.py", "Cargo.toml", "Cargo.lock"], text=True
    ).splitlines()
    names = [p for p in checked if p.endswith((".toml", ".lock", ".rs", ".py"))]
    tracked = ["materials.json", "calibration.json", "playback.json.gz", "targets.json.gz"]
    tracked += [x.name for x in sorted(HERE.iterdir()) if x.suffix in (".py", ".cpp", ".rs")]
    names += [str((HERE / n).relative_to(ROOT)) for n in tracked]
    names += [
        "spec/MANIFEST.json",
        "docs/decisions/0021-constrained-adaptive-routing.md",
        "docs/decisions/0022-ajoc-candidate-scoring.md",
        "docs/decisions/0023-program-selection.md",
        "docs/decisions/0024-ajoc-playback-targets.md",
    ]
    names += [
        f"docs/verification/m8-acceptance-ee91e76/{n}"
        for n in ["readback.py", "production.py", "streams.py", "manifest.json", "production.json.gz"]
    ]
    for source in names:
        if source.startswith("spec/"):
            continue
        subprocess.run(["git", "ls-files", "--error-unmatch", source], check=True, stdout=subprocess.DEVNULL)
    versions = {
        "python": sys.version.split()[0],
        "numpy": numpy.__version__,
        "soundfile": soundfile.__version__,
        "scipy": scipy.__version__,
        "pypdf": pypdf.__version__,
        "macOS": platform.mac_ver()[0],
        "host": platform.machine(),
        "toolchain": command("rustc", "--version"),
        "drp": command("drp", "--version"),
        "ffprobe": command("ffprobe", "-version"),
        "gpac": command("MP4Box", "-version"),
        "ICLForge": "5b4d9cd23663458b4d3b84d1666383eca310c957",
        "mac_bin": command("file", "-b", a.encoder),
        "linux_bin": command("file", "-b", a.linux_bin),
    }
    assert "arm64" in versions["mac_bin"] and "x86-64" in versions["linux_bin"]
    matrix = {
        "objects": COUNTS,
        "kbps": RATES,
        "modes": MODES,
        "auto_tune": SWITCHES,
        "aspx": False,
        "lfe": False,
        "routing": "adaptive",
        "scale_factor": 160,
        "input_split": "acceptance",
        "samples": 32768,
        "rate_hz": 48000,
        "decode_delay": 3361,
        "trim": 3392,
        "window": 512,
        "estimate_error_limit_db": 1e-4,
        "constraints": [
            "complete through drain",
            "matching layout and playback",
            "minimum >= reference",
            "mean >= reference",
        ],
        "ties": ["reference", "width ascending", "profile index ascending"],
        "profiles": list(profiles(WIDTHS[0], RATES[0]).values()),
    }
    record = {
        "baseline": commit,
        "versions": versions,
        "matrix": matrix,
        "limits": {n: row["limits"] for n, row in LIMITS.items()},
        "tools": {key: sha(value.read_bytes()) for key, value in vars(a).items() if key != "output"},
        "sha256": {n: sha((ROOT / n).read_bytes()) for n in sorted(set(names))},
    }
    save(a.output, record)
    print(commit, len(record["sha256"]), "frozen files", sha(a.output.read_bytes()))


if __name__ == "__main__":
    main()
