"""M9-8 独立播放选择。按实际版本、核心、对象数、等级、LFE、编码模式和两种封装分别登记。"""

import argparse
import gzip
import json
import subprocess
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from tempfile import TemporaryDirectory

import numpy as np
from audit import Spec, inspect, minimum, pcm, sha
from materials import RATE, Voice, materialize
from measure import markers
from readback import FILL
from reference import grid_position

SAMPLES = 16384
WINDOW = 8192
AMPLITUDE = 0.006
MODES = ("default", "core", "objects")
FORMATS = (".ac4", ".mp4")


def inputs(width, count):
    # 每列轮流接收不同频率的标记，首尾各 1024 采样淡入淡出。
    i = np.arange(SAMPLES)
    t = i / RATE
    taper = np.sin(np.minimum(1, np.minimum(i, SAMPLES - 1 - i) / 1024) * np.pi / 2) ** 2
    freqs = 187.5 + 375 * np.arange(count)
    voices = [
        Voice(AMPLITUDE * taper * np.sin(2 * np.pi * f * t), grid_position(width, o % width))
        for o, f in enumerate(freqs)
    ]
    low = 0.05 * np.sin(2 * np.pi * 93.75 * t)
    return voices, freqs, low


def render(path, root, frames, freqs, mode):
    signal, status = FILL.drp_pcm(path, root, "m2" if mode == "default" else "ajoc", mode)
    expected = SAMPLES if path.suffix == ".mp4" else (frames + 2) * 2048
    assert status["eos"] and status["crc_report_no"] and not status["error_lines"], status
    assert signal.shape == (expected, 6), (path.suffix, mode, signal.shape)
    if not signal.any():
        return "silent"
    # AC41 先略去整帧延迟。在节目中部逐频率取 5 个全带声道中最大的投影。
    begin = 4096 + (0 if path.suffix == ".mp4" else 3392)
    spectra = np.fft.rfft(signal[begin : begin + WINDOW, [0, 1, 2, 4, 5]].astype(float) / 32768, axis=0)
    bins = np.rint(freqs * WINDOW / RATE).astype(int)
    ratio = np.max(np.abs(spectra[bins]), axis=1) * (2 / WINDOW) / AMPLITUDE
    # 仅作有声标记检测，音质、泄漏和声像精度另验。
    if np.min(ratio) < 0.01:
        return "missing"
    return "audible"


def cases():
    for n in (5, 7, 9, 11):
        for objects in range(1, 21):
            for md in (1, 2, 3, 4, 7):
                if md == 4 or md >= minimum(n, objects):
                    for aspx in (False, True):
                        for lfe in (False, True):
                            yield Spec(n, objects, md, lfe, "aspx" if aspx else "simple")


def key(s):
    return f"{s.width}/{s.objects}/{s.level}/{s.mode}/{int(s.lfe)}"


def verify(args, s):
    voices, frequencies, low = inputs(s.width, s.objects)
    with TemporaryDirectory(dir=args.work) as tmp:
        root = Path(tmp)
        scene = materialize(root / "input", voices, low if s.lfe else None)
        opts = ["--core-channels", str(s.width), "--md-compat", str(s.level)]
        if s.mode == "aspx":
            opts += ["--aspx"]
        r = subprocess.run([args.encoder, *opts, scene, root], capture_output=True, text=True, check=False)
        if r.returncode:
            raise ValueError((key(s), r.stderr))
        files = [root / ("scene" + ext) for ext in FORMATS]
        raw, entries, _ = inspect(args.probe, files[0], s, root / "decoded")
        assert entries == list(range(len(raw)))
        dsi = subprocess.check_output([args.fields, files[1]], text=True)
        assert list(map(int, dsi.split())) == [s.level, s.width, s.objects]
        objects = pcm(root / "decoded", s.objects + int(s.lfe), len(raw), "objects")[int(s.lfe) :]
        core = pcm(root / "decoded", s.width + int(s.lfe), len(raw), "core")[int(s.lfe) :]

        def middle(x):
            return x[:, 3361 + 4096 : 3361 + 4096 + WINDOW]

        peaks = markers(middle(objects), frequencies, AMPLITUDE, must_match=False)
        core_bins = np.rint(frequencies * WINDOW / RATE).astype(int)
        core_peaks = np.argmax(abs(np.fft.rfft(middle(core), axis=1)[:, core_bins]), axis=0)
        assert np.array_equal(core_peaks, np.arange(s.objects) % s.width)
        result = {
            "objects_wrong": peaks["wrong"],
            "objects_pcm": sha(objects.tobytes()),
            "core_pcm": sha(core.tobytes()),
            "hashes": [sha(f.read_bytes()) for f in files],
        }
        if not args.skip_drp:
            result["drp"] = [render(f, root, len(raw), frequencies, mode) for f in files for mode in MODES]
        return result


def main():
    p = argparse.ArgumentParser(description=__doc__)
    for field in ["encoder", "probe", "fields", "work", "output"]:
        p.add_argument(field, type=lambda x: Path(x).resolve())
    p.add_argument("--jobs", type=int, default=5)
    p.add_argument("--skip-drp", action="store_true")
    p.add_argument("--sample", action="store_true")
    a = p.parse_args()
    configs = list(cases())
    if a.sample:
        configs = [
            s
            for s in configs
            if s.objects in (1, 15, 17, 20)
            and s.level == minimum(s.width, s.objects)
            and s.lfe == (s.objects >= 15)
            and s.mode == ("simple" if s.objects in (1, 17) else "aspx")
        ]

    def run(spec):
        try:
            return key(spec), verify(a, spec)
        except Exception as exc:
            raise RuntimeError(key(spec)) from exc

    meta = {
        "version": subprocess.check_output(["drp", "--version"], text=True, stderr=subprocess.STDOUT).strip()
        if not a.skip_drp
        else "skipped",
        "encoder": sha(a.encoder.read_bytes()),
        "probe": sha(a.probe.read_bytes()),
        "fields": sha(a.fields.read_bytes()),
        "script": sha(Path(__file__).read_bytes()),
    }
    # 中间结果逐行追加，支持长时间播放复测中断后的恢复。
    tmp = a.output.with_suffix(".jsonl")
    rows = {}
    if tmp.is_file():
        with tmp.open() as f:
            assert json.loads(next(f)) == meta
            rows = dict(json.loads(line) for line in f)
    else:
        tmp.write_text(json.dumps(meta) + "\n")
    with ThreadPoolExecutor(a.jobs) as pool, tmp.open("a") as f:
        todo = [c for c in configs if key(c) not in rows]
        for name, result in pool.map(run, todo):
            f.write(json.dumps([name, result]) + "\n")
            f.flush()
            rows[name] = result
            if len(rows) % 20 == 0:
                print(len(rows), "/", len(configs), flush=True)
    assert len(rows) == len(configs)
    out = json.dumps({"environment": meta, "rows": rows}, separators=(",", ":"), allow_nan=False).encode()
    a.output.write_bytes(gzip.compress(out, mtime=0))
    print(len(rows), "checked")


if __name__ == "__main__":
    main()
