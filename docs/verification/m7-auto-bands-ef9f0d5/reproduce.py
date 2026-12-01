"""用 `m3_encode --bands auto` 重编 M7-1 验收的 CBR 正例，与 `m7-1-b07e7f2` 登记的显式带数码流逐字节比较。

128 kbps、无 LFE 的正例应等于显式 7 带的登记码流，其余应等于显式 23 带的登记码流。另核对摘要的带数说明，
以及摘要的 dry 字节数等于登记的 dry 总位数向上取整。INPUTS 为 `m7-1-b07e7f2/cases.py prepare` 的输出。
"""

import argparse
from concurrent.futures import ThreadPoolExecutor
import hashlib
import json
from pathlib import Path
import re
import subprocess

HERE = Path(__file__).resolve().parent
REGISTRY = HERE.parent / "m7-1-b07e7f2" / "structure.json"
MODES = {"simple": "--dynamic-core", "aspx": "--aspx"}


def cases():
    result = [("noise15", mode, lfe, rate) for mode in MODES for lfe in (False, True) for rate in (128, 256, 768)]
    result.append(("noise15", "simple", False, 1500))
    result += [("noise5", "simple", False, rate) for rate in (128, 256, 768, 1500)]
    result += [("shared", mode, False, rate) for mode in MODES for rate in (128, 256, 768)]
    return result


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def encode(encoder, inputs, out, tracks, case):
    scene, mode, lfe, rate = case
    bands = 7 if rate == 128 and not lfe else 23
    key = f"{scene}-{mode}{'-lfe' if lfe else ''}-{rate}-b{bands}"
    dest = out / key
    dest.mkdir()
    path = inputs / scene / ("with-low.txt" if lfe else "scene.txt")
    result = subprocess.run(
        [encoder, MODES[mode], "--cbr", str(rate), "--bands", "auto", path, dest, "160"],
        capture_output=True,
        text=True,
        check=True,
    )
    hashes = {ext: sha(dest / f"{path.stem}{ext}") for ext in (".ac4", ".mp4")}
    registered = tracks[key]
    label = "accepted tier" if bands == 7 else "no accepted tier"
    dry_bytes = int(re.search(r"\((\d+) bytes of dry codewords\)", result.stdout)[1])
    checks = {
        "registered_hashes": hashes == registered["hashes"],
        "summary": f"dry parameter bands {bands} (automatic, {label})" in result.stdout,
        "dry_bytes_match": dry_bytes == -(-registered["dry_bits_total"] // 8),
    }
    return key, {"hashes": hashes, "dry_bytes": dry_bytes, **checks}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("encoder", type=Path)
    parser.add_argument("inputs", type=Path)
    parser.add_argument("out", type=Path)
    args = parser.parse_args()
    tracks = json.loads(REGISTRY.read_text())["tracks"]
    args.out.mkdir(parents=True)
    with ThreadPoolExecutor(3) as pool:
        results = dict(
            pool.map(lambda c: encode(args.encoder.resolve(), args.inputs.resolve(), args.out, tracks, c), cases())
        )
    record = {"encoder_sha256": sha(args.encoder), "streams": results}
    (args.out / "results.json").write_text(json.dumps(record, indent=1, ensure_ascii=False) + "\n")
    passed = [key for key, r in results.items() if r["registered_hashes"] and r["summary"] and r["dry_bytes_match"]]
    for key in results:
        print(("PASS " if key in passed else "FAIL ") + key)
    print(f"{len(passed)}/{len(results)} 条与登记的显式带数码流逐字节相同")
    return 0 if len(passed) == len(results) else 1


if __name__ == "__main__":
    raise SystemExit(main())
