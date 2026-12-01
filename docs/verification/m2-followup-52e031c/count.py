"""用独立写出的一个中置对象和一路 LFE 对照同一组载荷的两种计数读法。"""

import argparse
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory

import numpy as np

from common import Bits, FILL, HOP, forge, save, sha


def fixed_toc(raw, k, lfe, code):
    # 读取外部写帧器的单组、单音频子流配置。presentation、音频和 OAMD 依次为 0、1、2。
    b = Bits(raw[:32])
    b.expect((2, 2), (10, k), (1, 1), (3, 0), (1, 1), (4, 13), (1, 1),
             (1, 1), (1, 0), (1, 0), (1, 1), (2, 2))
    md = b.pos
    b.expect((3, 0), (1, 1), (3, 0), (6, 0))
    primary = b.pos
    b.expect((2, 0), (2, 0))
    after_lengths = b.pos
    b.expect((1, 0), (3, 0), (1, 0), (1, 0), (1, 0), (1, 1), (2, 0),
             (1, 1), (1, 0), (1, 1), (1, 0), (1, 1), (1, 1), (2, 2), (1, 0))
    count = b.pos
    b.expect((3, 1), (1, 1), (1, int(lfe)), (1, 0), (1, 0), (1, 1), (2, 1), (1, 0), (2, 3))
    sizes = []
    for _ in range(3):
        extra, size = b.take(1), b.take(10)
        if extra:
            high = b.take(2)
            while b.take(1):
                high = (high + 1) * 4 + b.take(2)
            size += high * 1024
        sizes.append(size)
    if b.pos % 8:
        b.expect((8 - b.pos % 8, 0))
    toc_bytes = b.pos // 8
    assert min(sizes) > 0 and toc_bytes + sum(sizes) == len(raw)
    # 两个兼容字段沿用 ADR-0004 的独立编码载荷对照；两种计数只相差 n_objects_code。
    bits = b.text[:md] + "001" + b.text[md + 3:primary] + "01" + b.text[primary + 2:after_lengths]
    bits += "00000000" + b.text[after_lengths:count] + f"{code:03b}" + b.text[count + 3:b.pos]
    assert len(bits) == 8 * (toc_bytes + 1)
    return int(bits, 2).to_bytes(toc_bytes + 1, "big") + raw[toc_bytes:]


def markers(pcm):
    # 稳态 8192 采样包含 128 个 750 Hz 周期和 16 个 93.75 Hz 周期。
    segment = pcm[6 * HOP:10 * HOP]
    assert len(segment) == 4 * HOP
    spectrum = np.abs(np.fft.rfft(segment.astype(np.float64), axis=0)) * (2 / len(segment))
    return {str(hz): np.round(spectrum[bin_], 6).tolist() for hz, bin_ in ((750, 128), (93.75, 16))}


def run(writer, probe, tmp):
    results = {}
    for source in ("mono", "full", "low", "both"):
        original = tmp / f"{source}.ac4"
        subprocess.run([writer, source, original], check=True)
        packets = FILL.raw_packets(original.read_bytes())
        lfe = source != "mono"
        for code in ((1, 2) if lfe else (1,)):
            raws = [fixed_toc(raw, i, lfe, code) for i, raw in enumerate(packets)]
            media = tmp / "variant.ac4"
            media.write_bytes(b"".join(map(FILL.sync, raws)))
            assert FILL.raw_packets(media.read_bytes()) == raws
            row = dict(frames=len(raws), source_sha256=sha(original.read_bytes()),
                       ac41_sha256=sha(media.read_bytes()))
            try:
                ess, mix, _, _ = forge(probe, tmp, raws, 1 + int(lfe))
            except subprocess.CalledProcessError as err:
                if code == 1 or err.returncode != 5:
                    raise
                row["forge"] = dict(driver_exit=err.returncode, refusal_at_frame=err.stderr.strip())
            else:
                row["forge"] = dict(objects=ess.shape[1], object_markers=markers(ess), mix_markers=markers(mix))
            for mode in ("default", "objects"):
                pcm, status = FILL.drp_pcm(media, tmp, "m2", mode)
                assert status["eos"] and status["crc_report_no"], status
                steady = pcm[6 * HOP:10 * HOP]
                row[mode] = dict(samples=len(pcm), parse_error=bool(status["error_lines"]), markers=markers(pcm),
                                 steady_nonzero_by_channel=np.count_nonzero(steady, axis=0).tolist())
            results[f"{source}-code{code}"] = row
    return results


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("writer", type=Path)
    p.add_argument("forge_probe", type=Path)
    p.add_argument("out", type=Path)
    args = p.parse_args()
    with TemporaryDirectory(dir=args.out.parent) as work:
        save(args.out, run(args.writer.resolve(), args.forge_probe.resolve(), Path(work).resolve()))
