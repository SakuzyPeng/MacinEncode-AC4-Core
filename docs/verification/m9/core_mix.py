"""从输入逐段重算混合声场。关闭内置评分重放全部不同的入选参数，独立测量核心输出。"""

import argparse
import gzip
import json
import shlex
import subprocess
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from tempfile import TemporaryDirectory

import numpy as np
from audit import packets, pcm, sha
from batch import serialize
from extensions import snr
from materials import LENGTH, materialize, scenes
from quality import CENTERS, band_errors
from readback import FILL
from reference import gains
from selection import file_hashes


def mix(width, voices):
    # 以独立位置插值按节目采样求和。此处只用于冻结的、输入增益均为 0 dB 的基础矩阵。
    reference = np.zeros((width, LENGTH))
    motion = np.zeros(LENGTH, dtype=bool)
    for voice in voices:
        assert voice.gain == 0
        trajectory = ((0, voice.position), *voice.events)
        for (begin, pos), end in zip(trajectory, [*(s for s, _ in voice.events), LENGTH], strict=True):
            signal = voice.signal[begin:end].astype("<f4").astype(float)
            reference[:, begin:end] += np.outer(gains(width, pos), signal)
            if begin:
                motion[max(0, begin - 1024) : begin + 1024] = True
    return reference, motion


def compare(program, trial, encoder, work, probe, record):
    count = int(program.split("/")[0])
    width = int(trial.split(".")[0])
    voices = scenes("acceptance", count)
    reference, motion = mix(width, voices)
    assert record["routing"][:2] == [0, 0] and "--estimate-quality" not in record["flags"]
    with TemporaryDirectory(dir=work) as wd:
        root = Path(wd)
        path = materialize(root / "input", voices)
        run = subprocess.run(
            [encoder, *shlex.split(record["flags"]), path, root],
            capture_output=True,
            text=True,
            check=True,
            timeout=300,
        )
        assert "estimated SNR" not in run.stderr and "selected trial" not in run.stderr
        files = {ext: root / ("scene" + ext) for ext in (".ac4", ".mp4")}
        assert file_hashes(files) == record["hashes"]
        # 本矩阵的入选配置未启用辅助列，重放时彻底关闭分配，排除额外路由对量化电平的影响。
        fixed = root / "fixed"
        fixed.mkdir()
        args = shlex.split(record["flags"])
        args.remove("--adaptive-downmix")
        subprocess.run(
            [encoder, *args, "--fixed-downmix", path, fixed], capture_output=True, check=True, timeout=300
        )
        for item in files.values():
            assert item.read_bytes() == (fixed / item.name).read_bytes()
        raw = FILL.raw_packets(files[".ac4"].read_bytes())
        out = root / "decoded"
        packets(probe, raw, record["entries"], out)
        core = pcm(out, width, len(raw))[:, 3361 : 3361 + LENGTH]
        assert sha(core.tobytes()) == record["core_sha256"]
        result = core.astype(float)
        active = reference.any(axis=1)
        assert not result[~active].any()
        total = snr(reference, result)
        level = float(10 * np.log10(np.sum(result**2) / np.sum(reference**2)))
        channels = [snr(x, y) if on else None for on, x, y in zip(active, reference, result, strict=True)]
        bands = [
            band_errors(x, y) if on else None for on, x, y in zip(active, reference, result, strict=True)
        ]
        row = {
            "fixed_identical": True,
            "snr_db": total,
            "level_db": level,
            "channel_snr_db": channels,
            "third_octave_db": bands,
            "inactive_columns": np.flatnonzero(~active).tolist(),
            "peak": float(abs(result).max()),
        }
        if motion.any():
            row["motion_snr_db"] = snr(reference[:, motion], result[:, motion])
            row["other_snr_db"] = snr(reference[:, ~motion], result[:, ~motion])
    return program + "/" + trial, row


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    for key in ("encoder", "probe", "programs", "work", "output"):
        p.add_argument(key, type=lambda x: Path(x).resolve())
    p.add_argument("--jobs", type=int, default=2)
    a = p.parse_args()
    records = json.loads(gzip.decompress(a.programs.read_bytes()))["rows"]
    items = []
    for key, group in records.items():
        selected = sorted({r["selected"] for r in group["cases"].values() if r["selected"]})
        items.extend((key, num, group["trials"][num]) for num in selected)

    def execute(case):
        key, num, record = case
        try:
            return compare(key, num, a.encoder, a.work, a.probe, record)
        except Exception as exc:
            raise RuntimeError((key, num)) from exc

    with ThreadPoolExecutor(a.jobs) as pool:
        rows = dict(pool.map(execute, items))
    assert len(rows) == len(items)
    result = {
        "program_rows_sha256": sha(serialize(records).encode()),
        "encoder": sha(a.encoder.read_bytes()),
        "probe": sha(a.probe.read_bytes()),
        "centers_hz": list(map(float, CENTERS)),
        "mix": rows,
    }
    a.output.write_bytes(gzip.compress(serialize(result).encode(), mtime=0))
    print(len(rows), "unique settings", min(r["snr_db"] for r in rows.values()), "dB minimum")
