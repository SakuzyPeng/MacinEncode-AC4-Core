"""改变 PCM 切块、手动重放的顺序和线程数。全部成功候选都在进程内比对原始帧，最终两种封装逐文件核对。"""

import argparse
import re
import shlex
import subprocess
from pathlib import Path
from tempfile import TemporaryDirectory

import numpy as np
from audit import save, sha
from materials import RATE, Voice, materialize
from measure import Tools, encode_both
from playback import inputs
from selection import details, parse


def sample(name):
    if name == "extension":
        voices, _, low = inputs(9, 6)
        # 使用 A-SPX、LFE 与非网格帧首的跨层移动。其余对象留在原位。
        voices[-1] = Voice(voices[-1].signal, (-1, 1, 1), ((4097, (1, -1, 0)), (12288, (-1, 1, 1))))
        return voices, low, 256, "balanced"
    if name == "sixteen":
        voices, _, _ = inputs(11, 16)
        return voices, None, 192, "quality"
    if name == "collision":
        i = np.arange(11265)
        voices = [
            Voice(amp * np.sin(2 * np.pi * freq * i / RATE), (0, 1, 0))
            for freq, amp in [(2625, 0.025), (2812.5, 0.00625)]
        ]
        return voices, None, 128, "quality"
    raise ValueError(name)


def check(a, tools, name):
    voices, low, rate, mode = sample(name)
    aspx = low is not None
    with TemporaryDirectory(dir=a.work) as folder:
        tmp = Path(folder)
        path = materialize(tmp / "input", voices, low)
        flags = [
            "--core-channels",
            mode,
            "--cbr",
            str(rate),
            "--auto-tune",
            "--report-candidates",
            "--estimate-quality",
            "--time-diff",
            "--oamd-reuse",
            "--iframe-interval",
            "4",
        ]
        if aspx:
            flags += ["--aspx"]
        text, files = encode_both(tools, path, tmp, flags)
        assert files, text
        trials, selected, _, ranks = parse(text)
        assert len(ranks) == 4
        chosen = trials[selected]["flags"]
        args = shlex.split(chosen)
        assert (
            args[args.index("--iframe-interval") + 1] == "4"
            and "--time-diff" in args
            and "--oamd-reuse" in args
        )
        row, _, _ = details(tools, tmp, voices, chosen, text, files, lfe=aspx)
        results = []
        for command, block, threads in [(a.order_mac, 8192, 1), (a.order_linux, 97, 3)]:
            dest = tmp / str(block)
            dest.mkdir()
            output = subprocess.check_output(
                [
                    command,
                    path,
                    dest,
                    str(block),
                    str(threads),
                    str(rate * 1000),
                    mode,
                    "aspx" if aspx else "simple",
                ],
                text=True,
                timeout=1200,
            )
            winner = re.match(r"winner (\d+) of (\d+)", output)
            assert (int(winner[1]), int(winner[2])) == (selected, len(trials))
            for f in files.values():
                assert (dest / f.name).read_bytes() == f.read_bytes()
            results.append(output)
        assert results[0] == results[1]
        row.update(
            winner=selected,
            trials=len(trials),
            failures=sum("rejected" in t for t in trials),
            trial_summary_sha256=sha(results[0].encode()),
        )
    return row


def main():
    p = argparse.ArgumentParser(description=__doc__)
    for name in ["encoder", "linux", "probe", "cold", "order_mac", "order_linux", "work", "output"]:
        p.add_argument(name, type=lambda x: Path(x).resolve())
    a = p.parse_args()
    tools = Tools(a.encoder, a.linux, a.probe, a.cold)
    rows = {}
    for name in ["collision", "extension", "sixteen"]:
        rows[name] = check(a, tools, name)
        print(name, rows[name]["trials"], "trials", rows[name]["failures"], "rejected", flush=True)
    save(a.output, rows)


if __name__ == "__main__":
    main()
