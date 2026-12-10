"""ADR-0018 的对象数、兼容等级、选择和身份。只登记 Dolby 样本的哈希和读回数值。"""

import argparse
from concurrent.futures import ThreadPoolExecutor
from dataclasses import replace
import json
from pathlib import Path
import re
import subprocess
from tempfile import TemporaryDirectory

import numpy as np

from streams import matrix, save, sha
from readback import FILL, FIXES, explicit, media, read_stream
from check_m2_short_timing import decode


def fields(path, gpac, n, md, lfe):
    out = json.loads(subprocess.check_output(["mediainfo", "--Output=JSON", path]))
    ext = next(t["extra"] for t in out["media"]["track"] if t["@type"] == "Audio")
    level = int(ext["Presentation"][0]["PresentationLevel"])
    layout = ext["Substream"][0]["ChannelMode"]
    assert (level, layout) == (md, f"A-JOC {n}.{int(lfe)} (5.{int(lfe)} object core)"), (path, layout, level)
    cmd = subprocess.check_output([gpac, path], text=True)
    assert list(map(int, cmd.split())) == [md, 5, n]
    r = subprocess.run(
        ["gpac", "-i", path, "inspect:full=true:xml=true:dur=0.05"],
        capture_output=True,
        text=True,
        check=True,
    )
    codec = re.search(r' Codec="([^"]+)"', r.stdout + r.stderr)[1]
    assert codec == f"ac-4.02.01.{md:02x}"
    return dict(
        mediainfo_level=level, mediainfo_layout=layout, gpac_level_core_upmix=cmd.strip(), gpac_codecs=codec
    )


def main():
    p = argparse.ArgumentParser(description=__doc__)
    for name in ("work", "fields", "seek", "dolby"):
        p.add_argument(name, type=lambda x: Path(x).resolve())
    p.add_argument("--jobs", type=int, default=5)
    a = p.parse_args()
    table = {}
    solos = []
    for c, stage in matrix().items():
        if 6 not in stage:
            continue
        d = a.work / "mac" / c.key
        files = media(d)
        md = c.level or (1 if c.objects <= 15 else 3 if c.objects <= 17 else 7)
        row = table[c.key] = fields(files[".mp4"], a.fields, c.objects, md, c.lfe)
        if c.mode == "simple":
            fs, entries = FIXES.packets(files)
            frames = read_stream(fs, entries, c, a.seek)
            assert len(entries) == len(frames)
            with TemporaryDirectory(dir=a.work) as wd:
                tmp = Path(wd)
                selection = {}
                for ext, path in files.items():
                    wav = tmp / "default.wav"
                    pcm = decode("drp", path, wav, "default")
                    wav.unlink()
                    assert pcm.shape == (c.samples if ext == ".mp4" else (len(fs) + 2) * 2048, 6)
                    selection[ext] = {"default": int(np.count_nonzero(pcm))}
                    for mode in ("core", "objects"):
                        pcm = FIXES.drp_pcm(path, tmp, mode)
                        assert pcm.shape == (c.samples if ext == ".mp4" else (len(fs) + 2) * 2048, 6)
                        selection[ext][mode] = int(np.count_nonzero(pcm))
                row["drp_nonzero"] = selection
                if selection[".ac4"]["objects"]:
                    solos.extend((c, o, frames) for o in range(c.objects))
                elif md != 7:
                    raise ValueError((c.key, "objects mode unexpectedly silent"))

    def isolate(task):
        c, o, frames = task
        with TemporaryDirectory(dir=a.work) as wd:
            tmp = Path(wd)
            pcm_files = []
            for f in frames:
                held = tuple((0 if i == o else "-inf", (31, 0, 0)) for i in range(c.objects))
                assert len(f.umx.blocks) == 1
                oa = replace(f.umx, held=held, blocks=((0, 0, held),))
                pcm_files.append(f.with_parameters(f.dmx, f.dry.wire, explicit(oa, True, False)))
            path = tmp / "solo.ac4"
            path.write_bytes(b"".join(map(FILL.sync, pcm_files)))
            pcm = FIXES.drp_pcm(path, tmp, "objects")[16384:32768, 2].astype(float)
            freq = 375 + 187.5 * np.arange(c.objects)
            amps = np.abs(np.fft.rfft(pcm)[np.rint(freq * len(pcm) / 48000).astype(int)])
            assert amps.max() > 0 and int(np.argmax(amps)) == o, (c.key, o, int(np.argmax(amps)))
            return c.key, o

    with ThreadPoolExecutor(a.jobs) as pool:
        for key, o in pool.map(isolate, solos):
            table[key].setdefault("drp_identified", []).append(o)
    commercial = fields(a.dolby, a.fields, 20, 4, True)
    commercial["sha256"] = sha(a.dolby.read_bytes())
    assert commercial["sha256"] == "4831735e2463b4a98b44d0b6c4f5d137175d8a1fba874878f70a6adb3ac527dc"
    save(a.work / "presentations.json", dict(tracks=table, dolby_256=commercial))


if __name__ == "__main__":
    main()
