"""M1 实解探针共用的编码、解码和结果记录。"""

import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys
from tempfile import TemporaryDirectory

import numpy as np
import soundfile as sf

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
sys.path.insert(0, str(ROOT / "tools"))
from check_m2_short_timing import DRP_OPTIONS, HOP

RATE = 48000
LIB_DELAY = 2625
DRP_DELAY = 3392


def sha(data):
    return hashlib.sha256(data).hexdigest()


def save(path, rows):
    path.write_text(json.dumps(rows, indent=2, ensure_ascii=False, allow_nan=False) + "\n")


def encode(examples, directory, wav, mode, cap):
    directory.mkdir()
    subprocess.run([examples / "m1_encode", wav, directory, "--" + mode, str(cap)],
                   check=True, capture_output=True)
    return directory / (wav.stem + ".ac4")


def lib_pcm(executable, media, qmf_input=None):
    env = os.environ.copy()
    env.pop("M1_QMF_PCM", None)
    if qmf_input is not None:
        env["M1_QMF_PCM"] = str(qmf_input)
    options = ["-f", "ac4"] if media.suffix == ".ac4" else ["-ignore_editlist", "1"]
    cmd = [executable, "-nostdin", "-v", "error", "-xerror", *options, "-i", media,
           "-map", "0:a:0", "-c:a", "pcm_f32le", "-f", "f32le", "pipe:1"]
    process = subprocess.run(cmd, env=env, capture_output=True, check=True, timeout=60)
    assert not process.stderr, process.stderr
    pcm = np.frombuffer(process.stdout, dtype="<f4")
    assert np.isfinite(pcm).all()
    return pcm


def drp_pcm(media, ref_level=-31):
    flags = list(DRP_OPTIONS)
    flags[flags.index("--ac4dec-out-ref-level") + 1] = str(ref_level)
    with TemporaryDirectory(dir=media.parent) as tmp:
        wav = Path(tmp) / "output.wav"
        cmd = ["drp", *flags, "--audio-out-file", wav, media]
        log = subprocess.check_output(cmd, cwd=tmp, stderr=subprocess.STDOUT,
                                      text=True, timeout=60)
        assert ("EoS detected" in log and re.search(r"CRC errors\s*:\s*No\b", log)
                and not re.search(r"\[ERROR\]|failed to parse|parsing error", log, re.I)), log
        audio, rate = sf.read(wav, dtype="int16", always_2d=True)
        assert rate == RATE and sf.info(wav).subtype == "PCM_16" and audio.shape[1] == 6
        assert not audio[:, [0, 1, 3, 4, 5]].any()
        return audio[:, 2].copy()
