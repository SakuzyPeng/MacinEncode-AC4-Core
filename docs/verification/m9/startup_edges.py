"""用独立入口之前的位置跳变控制第二个入口。比较其后短片边界的有声输出及 MP4 编辑长度。"""

import argparse
from pathlib import Path
from tempfile import TemporaryDirectory

import numpy as np
from audit import Spec, inspect, minimum, sha
from batch import batch, fingerprint
from materials import RATE, Voice, materialize
from measure import Tools, encode_both
from readback import FILL


def cases():
    for second, tail in [
        (1, 1056),
        (1, 1088),
        (2, 832),
        (2, 864),
        (2, 896),
        (2, 1056),
        (2, 1088),
        (3, 864),
        (3, 896),
        (3, 1088),
    ]:
        yield 5, second, tail, False
    for n in (5, 7, 9, 11):
        for aspx in (False, True):
            if n == 5 and not aspx:
                continue
            for second, tail in [(1, 1056), (1, 1088), (2, 864), (2, 896)]:
                yield n, second, tail, aspx


def probe(tools, work, case):
    width, second, tail, aspx = case
    size = (second - 1) * 2048 + tail
    events = tuple((2048 * i + 1, ((1 if i % 2 == 0 else -1), 1, 0)) for i in range(second - 1))
    x = 0.035 * np.cos(2 * np.pi * 750 * np.arange(size) / RATE)
    data = [Voice(x, (0, 1, 0), events)]
    md = 4 if width == 11 else minimum(width, 1)
    opts = ["--core-channels", str(width), "--iframe-interval", "24", "--md-compat", str(md)]
    if aspx:
        opts += ["--aspx"]
    with TemporaryDirectory(dir=work) as wd:
        tmp = Path(wd)
        src = materialize(tmp / "input", data)
        log, files = encode_both(tools, src, tmp, opts)
        assert files, log
        raw, entries, _ = inspect(
            tools.probe, files[".ac4"], Spec(width, 1, md, mode="aspx" if aspx else "simple"), tmp / "decoded"
        )
        assert entries == [0, second], (case, entries)
        result = {"entries": entries, "length": size, "frames": len(raw), "output": {}}
        for ext, f in files.items():
            signal, status = FILL.drp_pcm(f, tmp, "ajoc", "objects")
            assert status["eos"] and status["crc_report_no"] and not status["error_lines"], status
            assert len(signal) == (size if ext == ".mp4" else (len(raw) + 2) * 2048)
            start = 0 if ext == ".mp4" else 3392
            stream = signal[start : start + size].astype(float)
            active = np.flatnonzero(np.any(stream, axis=1))
            result["output"][ext] = {
                "sha256": sha(f.read_bytes()),
                "active": len(active),
                "first": int(active[0]) if len(active) else None,
                "peak": int(np.max(abs(stream))),
            }
    return result


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    for field in ("encoder", "linux", "linux_bin", "probe", "work", "output"):
        p.add_argument(field, type=lambda x: Path(x).resolve())
    p.add_argument("--jobs", type=int, default=2)
    a = p.parse_args()
    tools = Tools(a.encoder, a.linux, a.probe, None)
    tasks = [(f"{n}/{k}/{tail}/{int(aspx)}", (n, k, tail, aspx)) for n, k, tail, aspx in cases()]
    batch(
        a.jobs,
        a.output,
        fingerprint(["startup_edges"], [a.encoder, a.linux_bin, a.probe]),
        tasks,
        lambda t: probe(tools, a.work, t),
        interval=1,
    )
