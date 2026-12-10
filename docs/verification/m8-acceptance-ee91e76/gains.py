"""ADR-0013 固定中置标记。幅度和窗口与 M3 的 65 档单听诊断采用相同口径。"""

import argparse
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from dataclasses import replace
from tempfile import TemporaryDirectory
import subprocess

import numpy as np
import soundfile as sf

from streams import save, sha
from readback import FILL, FIXES, ROOT, mapping, read_stream, explicit
from check_ajoc_dry_quantization import COARSE_LEVELS, REGULARIZATION, marker_reference
from check_m3_levels import markers


def main():
    p = argparse.ArgumentParser(description=__doc__)
    for name in ("work", "encoder", "m2", "seek"):
        p.add_argument(name, type=lambda s: Path(s).resolve())
    p.add_argument("--jobs", type=int, default=4)
    a = p.parse_args()

    def one(db):
        with TemporaryDirectory(dir=a.work) as td:
            d = Path(td)
            g = 10 ** (db / 20)
            peak = min(16000, 1200 / g)
            sf.write(
                d / "tone.wav",
                np.rint(peak * np.sin(2 * np.pi * 4500 * np.arange(48000) / 48000)).astype("<i2"),
                48000,
            )
            scene = d / "g.txt"
            scene.write_text(f"object tone.wav\nposition 0 1 0\ngain {db}\n")
            r = subprocess.run(
                [a.encoder, "--dynamic-core", "--coarse", scene, d],
                check=True,
                capture_output=True,
                text=True,
            )
            media = d / "g.ac4"
            raw = FILL.raw_packets(media.read_bytes())
            ent = list(range(len(raw)))
            # 此处只有一个对象，矩阵读取沿用正式流的独立路径。
            from types import SimpleNamespace

            c = SimpleNamespace(
                objects=1,
                rate=0,
                level=1,
                lfe=False,
                mode="simple",
                bands=23,
                options="q",
                linked=False,
                key=db,
            )
            fs = read_stream(raw, ent, c, a.seek)
            pb = mapping()[23][12]
            ref, predicted = marker_reference([0, 0, 1, 0, 0], g, REGULARIZATION, COARSE_LEVELS)
            for f in fs[5:16]:
                got = [lane[pb] for lane in f.dry.rows[0][0]]
                assert got == ref and f.dry.coarse == (True,)
            audio = FIXES.drp_pcm(media, d, "objects")
            amplitude = markers(audio, 16384, 32768, [4500])[0, 2]
            original_measured = float(20 * np.log10(amplitude / (peak * g))) if amplitude else None
            # ADR-0008 第 6 条的电平参照是 0 dB 单听的同源 M2。保留原来带增益的核心及粗量化 dry。
            neutral = []
            for f in fs:
                held = tuple((0, pos) for _, pos in f.umx.held)
                assert len(f.umx.blocks) == 1
                o = replace(f.umx, held=held, blocks=((0, 0, held),))
                neutral.append(f.with_parameters(f.dmx, f.dry.wire, explicit(o, True, False)))
            restored = read_stream(neutral, ent, c, a.seek)
            assert all(
                x.core == y.core and x.dry == y.dry and x.dmx == y.dmx and y.umx.held[0][0] == 0
                for x, y in zip(fs, restored, strict=True)
            )
            solo = d / "solo.ac4"
            solo.write_bytes(b"".join(map(FILL.sync, neutral)))
            ref_scene = d / "m2.txt"
            ref_scene.write_text("object tone.wav\nposition 0 1 0\ngain 0\n")
            subprocess.run([a.m2, ref_scene, d, "160"], check=True, capture_output=True)
            m2, status = FILL.drp_pcm(d / "m2.ac4", d, "m2", "objects")
            assert status["eos"] and status["crc_report_no"] and not status["error_lines"]
            baseline = markers(m2, 16384, 32768, [4500])[0, 2]
            single = markers(FIXES.drp_pcm(solo, d, "objects"), 16384, 32768, [4500])[0, 2]
            measured = float(20 * np.log10(single / baseline)) if single else None
            compare = subprocess.run(
                [
                    "python3",
                    ROOT / "tools/check_ajoc_dry_quantization.py",
                    "--coarse",
                    "check",
                    "31",
                    "0",
                    "--gain-db",
                    str(db),
                    "--indices",
                    *map(str, got),
                    f"--measured-db={measured}",
                ],
                capture_output=True,
                text=True,
            )
            return dict(
                gain_db=db,
                centre_index=ref[2],
                predicted_db=predicted,
                measured_db=measured,
                original_oamd_pcm16_db=original_measured,
                error_db=None if measured is None else measured - predicted,
                passes=compare.returncode == 0,
                diagnostic=r.stderr.strip(),
                ac41_sha256=sha(media.read_bytes()),
                solo_sha256=sha(solo.read_bytes()),
                m2_sha256=sha((d / "m2.ac4").read_bytes()),
            )

    with ThreadPoolExecutor(a.jobs) as pool:
        rows = list(pool.map(one, range(-49, 16)))
    save(a.work / "gains.json", rows)
    print(sum(r["passes"] for r in rows), "of", len(rows))
    if not all(r["passes"] for r in rows):
        raise SystemExit("实际电平与预测之差超过 ADR-0013 的门限")


if __name__ == "__main__":
    main()
