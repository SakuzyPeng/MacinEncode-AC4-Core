"""与 20 对象的拥挤标记对照。保持原对象顺序、核心路由和 7 带，仅分开同一核心内的标记频率。"""

import argparse
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory

import numpy as np
import soundfile as sf

from streams import ANCHORS, save, sha
from readback import FIXES, FILL, media


def main():
    p = argparse.ArgumentParser(description=__doc__)
    for tool in ("work", "mac", "linux", "forge"):
        p.add_argument(tool, type=lambda s: Path(s).resolve())
    a = p.parse_args()
    FILL.FORGE = a.forge
    result = []
    n = 17 * 2048
    t = np.arange(n) / 48000
    with TemporaryDirectory(dir=a.work) as wd:
        tmp = Path(wd)
        frequencies = [(375, 3000, 6750, 12000)[i // 5] + 93.75 * (i % 5) for i in range(20)]
        lines = []
        for i, hz in enumerate(frequencies):
            sf.write(tmp / f"tone{i}.wav", 0.014 * np.sin(2 * np.pi * hz * t), 48000, subtype="PCM_16")
            lines.append(f"object tone{i}.wav\nposition {ANCHORS[i % 5]} 0\ngain 0\n")
        sf.write(tmp / "low.wav", 0.1 * np.sin(2 * np.pi * 60 * t), 48000, subtype="FLOAT")
        scene = tmp / "scene.txt"
        scene.write_text("".join(lines) + "lfe low.wav\n")
        for rate in (0, 768):
            flags = [
                "--aspx",
                "--bands",
                "7",
                "--iframe-interval",
                "24",
                "--time-diff",
                "--oamd-reuse",
                "--md-compat",
                "4",
            ]
            if rate:
                flags += ["--cbr", str(rate)]
            files = []
            for platform, exe in [("mac", a.mac), ("linux", a.linux)]:
                out = tmp / f"{platform}{rate}"
                out.mkdir()
                subprocess.run([exe, *flags, scene, out, "160"], capture_output=True, check=True)
                files.append(media(out))
            assert all(path.read_bytes() == files[1][ext].read_bytes() for ext, path in files[0].items())
            raw, entries = FIXES.packets(files[0])
            info = FILL.iclforge(raw, tmp, 21)
            obj = (
                np.fromfile(tmp / "icl.ess", dtype="<f4")
                .reshape(len(raw), 21, 2048)
                .transpose(1, 0, 2)
                .reshape(21, -1)
            )
            pcm = obj[1:, 3361 + 8192 : 3361 + 24576]
            bins = np.rint(np.array(frequencies) * pcm.shape[1] / 48000).astype(int)
            amp = abs(np.fft.rfft(pcm)[:, bins])
            strongest = amp.argmax(axis=1).tolist()
            assert strongest == list(range(20))
            result.append(
                dict(
                    rate_kbps=rate,
                    frequencies=frequencies,
                    strongest=strongest,
                    entries=entries,
                    hashes={ext: sha(p.read_bytes()) for ext, p in files[0].items()},
                    objects_sha256=info["essence_f32le_sha256"],
                )
            )
    save(a.work / "separated.json", result)


if __name__ == "__main__":
    main()
