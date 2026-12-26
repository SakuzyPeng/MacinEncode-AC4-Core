"""单独核对 DRP 4.3.0.19350 的短片起播边界。同一原始帧比较时间轴、入口数与两份封装。"""

import argparse
import json
import subprocess
from pathlib import Path
from tempfile import TemporaryDirectory

import numpy as np
from audit import Spec, inspect, minimum, pcm, sha
from batch import batch, fingerprint
from materials import RATE, Voice, materialize
from measure import Tools, encode_both
from readback import FILL


def tests():
    for length in [2048, 4096, 8192, 2752, 2753, 704, 705, 736, 1024, 1056, 1057, 1344, 512, 6144, 16384]:
        for move in (False, True):
            yield 5, length, move, False
    for width in [7, 9, 11]:
        for size in (512, 705, 2048, 4096, 8192):
            yield width, size, False, False
    for width in (5, 7, 9, 11):
        for length in (704, 705, 4096):
            yield width, length, False, True


def probe(tools, work, case):
    n, size, move, aspx = case
    signal = (0.035 * np.cos(2 * np.pi * 750 * np.arange(size) / RATE)).astype("<f4")
    source = Voice(signal, (0, 1, 0), ((1, (1, 1, 0)),) if move else ())
    md = 4 if n == 11 else minimum(n, 1)
    args = ["--core-channels", str(n), "--iframe-interval", "24", "--md-compat", str(md)]
    if aspx:
        args += ["--aspx"]
    with TemporaryDirectory(dir=work) as td:
        tmp = Path(td)
        path = materialize(tmp / "in", [source])
        log, files = encode_both(tools, path, tmp, args)
        assert files, log
        raw, entries, _ = inspect(
            tools.probe, files[".ac4"], Spec(n, 1, md, mode="aspx" if aspx else "simple"), tmp / "decoded"
        )
        objects = pcm(tmp / "decoded", 1, len(raw), "objects")[0, 3361 : 3361 + size].astype(float)
        snr = 10 * np.log10(np.sum(signal.astype(float) ** 2) / np.sum((signal - objects) ** 2))
        assert snr > 10, (case, snr)
        # 文件本身的呈现长度按 MP4 编辑列表核对，另列 DRP 播放时实际输出的采样数。
        stream = json.loads(
            subprocess.check_output(
                [
                    "ffprobe",
                    "-v",
                    "error",
                    "-of",
                    "json",
                    "-show_entries",
                    "stream=duration_ts,time_base,nb_frames",
                    files[".mp4"],
                ]
            )
        )["streams"][0]
        assert (
            stream["time_base"] == "1/48000"
            and stream["duration_ts"] == size
            and int(stream["nb_frames"]) == len(raw)
        )
        results = {}
        modes = ["objects"]
        if (n == 5 and not move and size in (512, 704, 705, 2048, 4096) and not aspx) or (
            n in (7, 9, 11) and size == 512
        ):
            modes += ["default", "core"]
        for mode in modes:
            for ext, path in files.items():
                data, status = FILL.drp_pcm(path, tmp, "m2" if mode == "default" else "ajoc", mode)
                assert status["eos"] and status["crc_report_no"] and not status["error_lines"], status
                expected = size if ext == ".mp4" else (len(raw) + 2) * 2048
                if ext == ".ac4":
                    assert len(data) == expected
                start = 0 if ext == ".mp4" else 3392
                active = np.flatnonzero(np.any(data[start : start + size], axis=1))
                results[f"{mode}/{ext}"] = {
                    "output_samples": len(data),
                    "length_error": len(data) - expected,
                    "active_samples": len(active),
                    "first": int(active[0]) if len(active) else None,
                    "last": int(active[-1]) if len(active) else None,
                    "raw_nonzero": int(np.count_nonzero(data)),
                }
        return {
            "hashes": {k: sha(f.read_bytes()) for k, f in files.items()},
            "snr": float(snr),
            "entries": entries,
            "frames": len(raw),
            "edit_samples": size,
            "md_compat": md,
            "drp": results,
        }


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    for name in ["encoder", "linux", "linux_bin", "probe", "work", "output"]:
        p.add_argument(name, type=lambda x: Path(x).resolve())
    p.add_argument("--jobs", type=int, default=2)
    a = p.parse_args()
    tools = Tools(a.encoder, a.linux, a.probe, None)
    jobs = [(f"{n}/{size}/{int(move)}/{int(aspx)}", (n, size, move, aspx)) for n, size, move, aspx in tests()]
    metadata = fingerprint(["startup_checks"], [a.encoder, a.linux_bin, a.probe])
    batch(a.jobs, a.output, metadata, jobs, lambda task: probe(tools, a.work, task), interval=1)
