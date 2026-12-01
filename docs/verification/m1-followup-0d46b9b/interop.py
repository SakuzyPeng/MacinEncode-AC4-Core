"""用同一份 997 Hz 音频载荷复测子流次序、响度元数据和版本字段。"""

import argparse
from pathlib import Path
import re
import subprocess
import sys
from tempfile import TemporaryDirectory

import numpy as np
import soundfile as sf

from common import DRP_DELAY, HERE, HOP, LIB_DELAY, RATE, drp_pcm, encode, lib_pcm, save, sha

sys.path.insert(0, str(HERE.parent / "m6-acceptance-863bd0f"))
from structure import Bits, FILL, demux


def variant(raw, number, pres_first, dialnorm):
    # ADR-0003 的单声道 TOC。两个索引从 bit 55、65 开始，索引表从 bit 68 开始。
    prefix = "".join(f"{v:08b}" for v in raw[:9])[:68]
    assert prefix[:12] == f"10{number:010b}" and prefix[55:57] == "01" and prefix[65:67] == "00"
    # 先按两项索引表重建原 TOC（包括扩展长度），再改索引、长度表和载荷。
    bits = Bits(raw[:24])
    bits.pos = len(prefix)
    bits.expect((2, 2))
    sizes = []
    for _ in range(2):
        extended, low = bits.take(1), bits.take(10)
        high = 0
        if extended:
            high = bits.take(2)
            while bits.take(1):
                high = 4 * (high + 1) + bits.take(2)
        sizes.append(1024 * high + low)
    toc = FILL.make_toc(prefix, sizes)
    assert raw.startswith(toc) and sizes[1] == 3 and len(raw) == len(toc) + sum(sizes)
    audio, pres = raw[len(toc):-3], raw[-3:]
    assert pres == bytes.fromhex("7c0400")
    pres = bytes([dialnorm]) + pres[1:]
    if pres_first:
        prefix = prefix[:55] + "00" + prefix[57:65] + "01" + prefix[67:]
        subs = [pres, audio]
    else:
        subs = [audio, pres]
    return FILL.make_toc(prefix, list(map(len, subs))) + b"".join(subs)


def read_fields(media, count, pres_first, dialnorm):
    trace = subprocess.check_output(["mediainfo", "--Details=1", "--ParseSpeed=1.0", media], text=True)

    def values(field):
        return list(map(int, re.findall(rf"\b{field}:\s+(\d+) ", trace)))

    assert values("sequence_counter") == list(range(count))
    assert set(values("bitstream_version")) == {2} and set(values("presentation_version")) == {1}
    assert set(values("mdcompat")) == {0} and set(values("dialnorm_bits")) == {dialnorm}
    indices = values("substream_index")
    assert indices and indices == [int(not pres_first), int(pres_first)] * (len(indices) // 2)
    return indices[:2]


def gain_db(output, reference):
    # 跳过首尾，按输入时间 [8192, 81920) 测能量比。
    a, b = (pcm[8192:81920].astype(np.float64) for pcm in (output, reference))
    assert a.size == b.size == 73728 and a.any() and b.any()
    return round(float(10 * np.log10(np.dot(a, a) / np.dot(b, b))), 4)


def probe(examples, libre, signals, tmp):
    wav = signals / "sine_997hz_m20dbfs.wav"
    assert sf.info(wav).samplerate == RATE and sf.info(wav).frames == 98304
    original = encode(examples, tmp / "base", wav, "adaptive", 136)
    data = original.with_suffix(".mp4").read_bytes()
    frames = FILL.raw_packets(original.read_bytes())
    assert len(frames) == 50 and len(data.split(b"mdat" + b"".join(frames))) == 2
    rows = []
    baseline_lib = baseline_drp = None
    ordered = {}
    for pres_first in (False, True):
        for dialnorm in (124, 92):
            raw = [variant(frame, k, pres_first, dialnorm) for k, frame in enumerate(frames)]
            media = tmp / f"order-{int(pres_first)}-dial-{dialnorm}.ac4"
            mp4 = media.with_suffix(".mp4")
            media.write_bytes(b"".join(map(FILL.sync, raw)))
            mp4.write_bytes(data.replace(b"mdat" + b"".join(frames), b"mdat" + b"".join(raw), 1))
            assert FILL.raw_packets(media.read_bytes()) == demux(mp4, mp4.read_bytes()) == raw
            if not pres_first and dialnorm == 124:
                assert raw == frames and mp4.read_bytes() == data
            for path in (media, mp4):
                indices = read_fields(path, len(frames), pres_first, dialnorm)
            codecs = subprocess.check_output(["mp4info", mp4], text=True)
            assert re.search(r"Codec String:\s+ac-4\.02\.01\.00\b", codecs)
            native = lib_pcm(libre, media)
            assert len(native) == len(raw) * HOP and np.array_equal(native, lib_pcm(libre, mp4))
            if baseline_lib is None:
                baseline_lib = native
            assert np.array_equal(native, baseline_lib)
            for level in (-31, -23):
                edited = drp_pcm(mp4, level)
                sync = drp_pcm(media, level)
                assert len(edited) == 98304 and np.array_equal(edited, sync[DRP_DELAY:DRP_DELAY+len(edited)])
                if baseline_drp is None:
                    baseline_drp = edited
                if pres_first:
                    assert np.array_equal(edited, ordered[dialnorm, level])
                else:
                    ordered[dialnorm, level] = edited
                rows.append(dict(presentation_audio_indices=indices, dialnorm_bits=dialnorm,
                                 drp_reference_db=level, ac41_sha256=sha(media.read_bytes()),
                                 mp4_sha256=sha(mp4.read_bytes()), drp_program_i16le_sha256=sha(edited.astype("<i2").tobytes()),
                                 drp_gain_db=gain_db(edited, baseline_drp),
                                 lib_untrimmed_f32le_sha256=sha(native.tobytes()),
                                 lib_gain_db=gain_db(native[LIB_DELAY:], baseline_lib[LIB_DELAY:])))
    return dict(frames_per_stream=len(frames), source_wav_sha256=sha(wav.read_bytes()),
                bento4_codec_string="ac-4.02.01.00", rows=rows)


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    for name in ("examples", "librempeg", "signals", "out_json"):
        p.add_argument(name, type=Path)
    args = p.parse_args()
    with TemporaryDirectory(dir=args.out_json.parent) as temp:
        save(args.out_json, probe(args.examples.resolve(), args.librempeg.resolve(),
                                  args.signals.resolve(), Path(temp).resolve()))
