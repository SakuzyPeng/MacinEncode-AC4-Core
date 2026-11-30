"""从 ICLForge 给出的字段边界解出截片矩阵，并核对独立候选扫描、负例和历史哈希。"""

import argparse
import json
import struct
import subprocess
from pathlib import Path

from replay import PROBE, REGRESSION, VERIFICATION, load_module, save, sha
from structure import Bits, FILL, records


def transmitted_dry(driver, raw):
    output = subprocess.run([driver], input=struct.pack("<BI", 1, len(raw)) + raw,
                            capture_output=True, check=True).stdout.decode()
    fields = [line.split() for line in output.splitlines() if line.endswith(" b_oamd_extension_present")]
    offset, width, value = map(int, fields[0][1:4])
    assert width == 1 and value == 0
    b = Bits(raw)
    b.pos = offset
    b.expect((1, 0), (3, 0), (15, 0x7fff), (2, 1), (5, 0), (6, 0))
    for _ in range(15):
        b.expect((5, 0))
    b.expect((1, 1))
    first_bit = b.pos
    root = VERIFICATION.parents[1]
    prototype = load_module("huffman", root / "tools/check_ajoc_huffman.py")
    arrays = prototype.parse_arrays(prototype.attachment_source(root / "spec"))

    def book(kind):
        prefix = f"AJOC_HCB_DRY_FINE_{kind}"
        return {(width, code): symbol for symbol, (width, code) in enumerate(
            zip(arrays[prefix + "_LEN"], arrays[prefix + "_CW"], strict=True))}

    def symbol(codebook):
        code = 0
        for width in range(1, 33):
            code = (code << 1) | b.take(1)
            if (width, code) in codebook:
                return codebook[width, code]
        raise ValueError("dry Huffman 码字无效")

    first, delta = book("F0"), book("DF")
    indices = bytearray()
    for _ in range(15):
        for _ in range(5):
            index = symbol(first)
            indices.append(index)
            for _ in range(1, 23):
                index = (index + symbol(delta)) % 101
                indices.append(index)
    end_bit = b.pos
    b.expect((4, 8), (15, 0))  # ajoc_dmx_de_data()，无对话对象
    return dict(indices=len(indices), sha256=sha(indices), raw_bit_range=[first_bit, end_bit])


def verify(work, seek):
    historical = json.loads((PROBE / "results.json").read_text())
    registered = historical["cbr_controls"]
    scan = (work / "control-sweep.log").read_text()
    assert "CROP first fit 41, 604 B" in scan and "CROP minimum 604 B across all 256 offsets" in scan
    assert "CAP255 first frame at delta 0 and 36: [1818, 89] B" in scan
    control_sha = {}
    for key, record in registered["streams"].items():
        control_sha[key] = sha((work / "historical-controls" / (key + ".ac4")).read_bytes())
        assert control_sha[key] == record["sync_sha256"]
    negative = "ConstantRateBudgetExceeded { frame: 0, budget_bytes: 603, required_bytes: 604 }"
    for platform in ("mac", "linux"):
        assert (work / f"negative-{platform}.txt").read_text().strip() == negative
        captured = json.loads((work / f"old-noise-{platform}.json").read_text())
        assert captured == historical["fixed_quantization"]["rows"]
    raw, = FILL.raw_packets((work / "prefix/crop.ac4").read_bytes())
    first = next(records(work / "crop-complete.record"))
    assert first == (41, 0, raw) and len(raw) == 604
    dry = transmitted_dry(seek, raw)
    assert dry["indices"] == 1725 and dry["sha256"] == registered["first_frame_search"]["at_113250_bps"]["dry_indices_sha256"]
    old = load_module("m5", REGRESSION / "replay.py")
    old.compare(work / "scenes", work / "fixed-mac", work / "fixed-linux")
    fixed_digests = {}
    for ext in ("ac4", "mp4"):
        tail = Path("noise5-lfe-aspx-fixed") / ("noise5-lfe." + ext)
        data = (work / "mac" / tail).read_bytes()
        assert data == (work / "linux" / tail).read_bytes()
        fixed_digests[ext] = sha(data)
    assert fixed_digests["ac4"] == registered["lfe_comparison"]["fixed_sync_sha256"]
    return dict(budget_604=dict(first_offset=41, fill_bytes=0, dry=dry, offsets_scanned=256,
                                min_unpadded_bytes=604, all_zero_offset_64_bytes=606),
                budget_603=dict(frame=0, budget_bytes=603, required_bytes=604, mac_and_linux=negative),
                registered_control_streams_sha256=control_sha, fixed_noise5_lfe=fixed_digests,
                historical_fixed_noise=dict(positives=1, rejected=7, matches_both_platforms=True),
                historical_m5=dict(ac41_mp4_pairs=38, negative_cases=8, matches_both_platforms=True))


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("work", type=Path)
    p.add_argument("seek_driver", type=Path)
    args = p.parse_args()
    result = verify(args.work.resolve(), args.seek_driver.resolve())
    save(args.work / "controls.json", result)
    print(result["budget_604"], result["budget_603"])
