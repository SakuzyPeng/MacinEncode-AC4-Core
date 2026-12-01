"""替换采样 2047 历史用例的起音变换块，核对其余帧及整条流的频带。"""

import argparse
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory

import numpy as np
import soundfile as sf

from common import DRP_DELAY, HOP, LIB_DELAY, RATE, drp_pcm, encode, lib_pcm, save, sha
from interop import FILL
from transients import burst, display, failures, pcm16, qmf, reference_tables, report


def probe(examples, libre, injected, tmp):
    x = burst(20261130, 2047, 480)
    wav, donor = tmp / "edge.wav", tmp / "donor.wav"
    sf.write(wav, x, RATE, subtype="FLOAT")
    # 变换块 1 的两半分别取输入 [0, 2048)、[2048, 4096)。
    sf.write(donor, x[:2*HOP], RATE, subtype="FLOAT")
    baseline = encode(examples, tmp / "base", wav, "refine", 136)
    frames = FILL.raw_packets(baseline.read_bytes())
    direct, _ = report(examples, wav, x, False, tmp)
    path = tmp / "input.f32"
    np.pad(x * 32768, (HOP, (len(frames)-1)*HOP-len(x))).astype("<f4").tofile(path)
    ideal = lib_pcm(injected, baseline, path)[LIB_DELAY:LIB_DELAY + len(x)]
    full, _ = report(examples, wav, ideal, False, tmp)
    qwin, _ = reference_tables()
    limited, _ = report(examples, wav, pcm16(qmf(x, qwin, 48, 352)), True, tmp)
    rows, second = [], {}
    for scale in [102, *range(103, 113), 135]:
        folder = tmp / f"second-{scale}"
        folder.mkdir()
        proc = subprocess.run([examples / "m1_encode", donor, folder, str(scale)], capture_output=True, text=True)
        if scale == 102:
            assert proc.returncode != 0 and "frame 1:" in proc.stderr and "above 8191" in proc.stderr
            rows.append(dict(scale=scale, unrepresentable=proc.stderr.strip()))
            continue
        proc.check_returncode()
        second[scale] = FILL.raw_packets((folder / "donor.ac4").read_bytes())[1]
    assert second[105] == frames[1]
    # 块 0 仅需要前 2048 个输入采样。单独生成，避免块 1 的幅值上限限制块 0 的对照。
    first = {}
    sf.write(donor, x[:HOP], RATE, subtype="FLOAT")
    for scale in (100, 99, 98, 96, 92, 88):
        folder = tmp / f"first-{scale}"
        folder.mkdir()
        subprocess.run([examples / "m1_encode", donor, folder, str(scale)], check=True, capture_output=True)
        first[scale] = FILL.raw_packets((folder / "donor.ac4").read_bytes())[0]
    assert first[100] == frames[0]
    # 块 2 的重叠贡献从输入采样 2048 起，仍可经 QMF 影响前一跳。
    third = {}
    sf.write(donor, x[:3*HOP], RATE, subtype="FLOAT")
    for scale in (125, 124, 122, 120, 116, 112, 108):
        folder = tmp / f"third-{scale}"
        folder.mkdir()
        subprocess.run([examples / "m1_encode", donor, folder, str(scale)], check=True, capture_output=True)
        third[scale] = FILL.raw_packets((folder / "donor.ac4").read_bytes())[2]
    assert third[125] == frames[2]
    choices = [(100, b, 125) for b in second]
    choices += [(a, b, 125) for a in first if a != 100 for b in (103, 104, 105)]
    choices += [(100, b, c) for b in (103, 104, 105) for c in third if c != 125]
    for a, b, c in choices:
        folder = tmp / f"trial-{a}-{b}-{c}"
        folder.mkdir()
        raw = [first[a], second[b], third[c], *frames[3:]]
        assert (raw == frames) == ((a, b, c) == (100, 105, 125))
        stream = folder / "trial.ac4"
        stream.write_bytes(b"".join(map(FILL.sync, raw)))
        assert FILL.raw_packets(stream.read_bytes()) == raw
        lib = lib_pcm(libre, stream)[LIB_DELAY:LIB_DELAY+len(x)]
        drp = drp_pcm(stream)[DRP_DELAY:DRP_DELAY+len(x)]
        assert len(lib) == len(drp) == len(x)
        lr, lib_snr = report(examples, wav, lib, False, tmp)
        dr, drp_snr = report(examples, wav, drp, True, tmp)
        rows.append(dict(first_scale=a, scale=b, third_scale=c, bytes=stream.stat().st_size, ac41_sha256=sha(stream.read_bytes()),
                         lib_frame0_db=display(lr[0]), drp_frame0_db=display(dr[0]),
                         lib_snr_db=lib_snr, drp_passband_snr_db=drp_snr,
                         lib_direct_fail=list(failures(lr, direct)), lib_qmf64_fail=list(failures(lr, full)),
                         drp_qmf48_fail=list(failures(dr, limited))))
    return rows


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    for name in ("examples", "librempeg", "injected_librempeg", "out_json"):
        p.add_argument(name, type=Path)
    args = p.parse_args()
    with TemporaryDirectory(dir=args.out_json.parent) as work:
        save(args.out_json, probe(args.examples.resolve(), args.librempeg.resolve(),
                                  args.injected_librempeg.resolve(), Path(work).resolve()))
