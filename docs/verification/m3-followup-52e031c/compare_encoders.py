#!/usr/bin/env python3
"""供复核脚本当作 m3_encode 调用。两个平台以同一输入编码，输出和诊断逐字节一致后登记。"""
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory


def main():
    source, destination, *options = sys.argv[1:]
    scene, out = Path(source).resolve(), Path(destination).resolve()
    mac = subprocess.run([os.environ["M3_VERIFY_MAC"], scene, out, *options], capture_output=True, check=True)
    with TemporaryDirectory(dir=out) as tmp:
        linux = subprocess.run([os.environ["M3_VERIFY_LINUX"], scene, tmp, *options], capture_output=True, check=True)
        assert mac.stderr == linux.stderr, (scene.name, mac.stderr, linux.stderr)
        hashes = {}
        for ext in (".ac4", ".mp4"):
            name = scene.with_suffix(ext).name
            data = (out / name).read_bytes()
            assert data == (Path(tmp) / name).read_bytes(), name
            hashes[ext] = hashlib.sha256(data).hexdigest()
    record = dict(scene=scene.stem, ceiling=int(options[0]) if options else 160, hashes=hashes)
    with open(os.environ["M3_VERIFY_LOG"], "a", encoding="utf-8") as log:
        log.write(json.dumps(record, separators=(",", ":")) + "\n")
    sys.stdout.buffer.write(mac.stdout)
    sys.stderr.buffer.write(mac.stderr)


if __name__ == "__main__":
    main()
