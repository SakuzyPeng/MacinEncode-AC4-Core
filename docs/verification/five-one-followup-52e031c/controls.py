"""5.1 单变量对照。分别改变 300 Hz 的边界长块、六声道脉冲的编辑起点与载荷大小。"""

import struct

import numpy as np

from probe import (CAPS, DELAYS, FILL, HISTORY, HOP, cosine, demux, encode, lfe_only,
                   lib_pcm, native_program, quality, render, run, sha, write_pcm)
from reference import blocks, project_28
from structure import Bits


def public_stream(examples, work, name, pcm, cap):
    wav = work / (name + ".wav")
    write_pcm(wav, pcm)
    result = encode(examples, wav, cap)
    assert result.returncode == 0, result.stderr
    stream = wav.with_suffix(".ac4")
    movie = wav.with_suffix(".mp4").read_bytes()
    raw = FILL.raw_packets(stream.read_bytes())
    assert raw == demux(wav.with_suffix(".mp4"), movie)
    return stream, raw, movie


def with_counter(raw, old, new):
    # TS103190-2:v1.3.1:6.2.1.1，码流版本 2 后紧接十位 sequence_counter。
    header = int.from_bytes(raw[:2], "big")
    assert header >> 4 == (2 << 10) + old
    return ((2 << 14) | (new << 4) | (header & 15)).to_bytes(2, "big") + raw[2:]


def repack(movie, original, changed):
    # 这批 MP4 只有一个 chunk。帧数、stco、elst 与 dac4 相同，更新 stsz 和末尾 mdat。
    def stsz(packets):
        return b"stsz" + struct.pack(f">{3 + len(packets)}I", 0, 0, len(packets), *map(len, packets))

    def mdat(packets):
        body = b"".join(packets)
        return struct.pack(">I4s", len(body) + 8, b"mdat") + body

    tail = mdat(original)
    assert len(original) == len(changed) and movie.endswith(tail)
    header = movie[:-len(tail)]
    assert header.count(stsz(original)) == 1
    return header.replace(stsz(original), stsz(changed)) + mdat(changed)


def mirror_controls(examples, libre, work, n):
    work.mkdir()
    x = cosine(n).astype("<f4").astype(float)
    middle = slice(n // 4, 3 * n // 4)
    models = {}
    for mode in ("constant", "symmetric"):
        _, ideal = project_28(blocks(x, mode), n)
        level = 10 * np.log10(np.sum(ideal[middle] ** 2) / np.sum(x[middle] ** 2))
        snr = 10 * np.log10(np.sum(x ** 2) / np.sum((ideal - x) ** 2))
        models[mode] = dict(middle_vs_input_db=round(float(level), 6), overall_snr_db=round(float(snr), 4))
    guard = 5  # 300 Hz 的 64 个整周期，保留原长块的网格和输入端点相位
    donor = np.pad(x, guard * HOP, mode="symmetric")
    last = (n + HOP - 1) // HOP
    edges = [j for j in range(last + 1) if j == 0 or (j + 1) * HOP > n]
    trials = [("zero", []), ("mirrored", edges)]
    if n == 50 * HOP:
        trials.extend((("first", [0]), ("last", [last])))
    rows = {}
    for cap in CAPS:
        base, raw, movie = public_stream(examples, work, f"base-{cap}", lfe_only(x), cap)
        if n == 50 * HOP:
            history = HISTORY["macos_linux_vectors"]["LFE__cosine_300hz_m06dbfs_even"][str(cap)]
            assert sha(base.read_bytes()) == history["ac4_sha256"] and sha(movie) == history["mp4_sha256"]
        _, expanded, _ = public_stream(examples, work, f"guard-{cap}", lfe_only(donor), cap)
        mirrored = [with_counter(expanded[j + guard], j + guard, j) for j in range(last + 1)]
        assert [j for j, packet in enumerate(mirrored) if raw[j] != packet] == edges
        variants = {}
        baseline = {}
        for label, indices in trials:
            changed = raw.copy()
            for index in indices:
                changed[index] = mirrored[index]
            media = work / f"{label}-{cap}.ac4"
            mp4 = media.with_suffix(".mp4")
            media.write_bytes(b"".join(map(FILL.sync, changed)))
            mp4.write_bytes(repack(movie, raw, changed))
            assert FILL.raw_packets(media.read_bytes()) == demux(mp4, mp4.read_bytes()) == changed
            if not indices:
                assert media.read_bytes() == base.read_bytes() and mp4.read_bytes() == movie
            drp, lib = render(media), lib_pcm(libre, media)
            assert np.array_equal(render(mp4), drp[3392:3392 + len(x)])
            assert np.array_equal(lib_pcm(libre, mp4), lib)
            decoders = {}
            width = min(1024, len(drp) - DELAYS["drp"] - n, len(lib) - DELAYS["lib"] - n)
            assert width > 0
            for decoder, pcm in (("lib", lib), ("drp", drp)):
                y = native_program(pcm, decoder, len(x))
                if not indices:
                    baseline[decoder] = y
                elif label == "first":
                    assert np.array_equal(y[-HOP:], baseline[decoder][-HOP:])
                elif label == "last":
                    assert np.array_equal(y[:HOP], baseline[decoder][:HOP])
                start = DELAYS[decoder]
                stop = start + len(x)
                outside = [pcm[start - width:start, 3], pcm[stop:stop + width, 3]]
                unit = 32768 if decoder == "drp" else 1
                peaks = [round(float(np.max(abs(section.astype(float)))) / unit, 6) for section in outside]
                decoders[decoder] = dict(original=quality(x, x, y), pre_and_post_peak_fs=peaks)
            variants[label] = dict(replaced_blocks=indices, ac4_sha256=sha(media.read_bytes()),
                mp4_sha256=sha(mp4.read_bytes()), frames=len(raw), bytes=media.stat().st_size,
                inactive_nonzero=0, outside_samples_per_side=width, decoders=decoders)
        rows[cap] = variants
    return dict(unquantized_28_lines=models, caps=rows)


def peaks(pcm):
    mag = abs(pcm.astype(float))
    return [np.flatnonzero(channel == channel.max()).tolist() for channel in mag.T]


def timing_controls(examples, libre, work):
    n = 48000
    pcm = np.zeros((n, 6))
    pcm[[4800, 9600, 14400, 19200, 24000], [0, 1, 2, 4, 5]] = 0.5
    pcm[:, 3] = 0.5 * np.exp(-0.5 * ((np.arange(n) - 28800) / 127) ** 2)
    rows = {}
    for cap in CAPS:
        stream, raw, movie = public_stream(examples, work, f"pulse-{cap}", pcm, cap)
        history = HISTORY["macos_linux_vectors"]["pulses"][str(cap)]
        assert sha(movie) == history["mp4_sha256"] and sha(stream.read_bytes()) == history["ac4_sha256"]
        sync = {"drp": render(stream), "lib": lib_pcm(libre, stream)}
        assert movie.count(b"elst") == 1
        pos = movie.index(b"elst") + 4
        assert struct.unpack_from(">IIII", movie, pos) == (0, 1, n, 3392)
        by_edit = {}
        for delay in (3392, 2625):
            variant = bytearray(movie)
            struct.pack_into(">I", variant, pos + 12, delay)
            media = work / f"edit-{cap}-{delay}.mp4"
            media.write_bytes(variant)
            assert demux(media, variant) == raw and np.array_equal(lib_pcm(libre, media), sync["lib"])
            edited = {"drp": render(media), "lib": lib_pcm(libre, media, edits=True)}
            for name, output in edited.items():
                assert np.array_equal(output, sync[name][delay:delay + n])
            by_edit[delay] = dict(samples=n, mp4_sha256=sha(variant), equals_sync_slice=True,
                                  drp_peaks=peaks(edited["drp"]), lib_peaks=peaks(edited["lib"]))
        rows[cap] = by_edit
    return rows


def payload_controls(examples, libre, work):
    rows = {}
    for amplitude, expected in ((0.001801, 8192), (0.001803, 8193)):
        pcm = np.zeros((48000, 6))
        pcm[[4800, 4813, 4826], [0, 1, 2]] = [0.5, 0.5, amplitude]
        wav = work / f"payload-{expected}.wav"
        write_pcm(wav, pcm)
        result = encode(examples, wav, 160)
        if expected == 8193:
            assert result.returncode and "frame 2" in result.stderr and "total 8193 bytes" in result.stderr
            assert not any(wav.with_suffix(ext).exists() for ext in (".ac4", ".mp4"))
            rows[expected] = dict(centre_amplitude=amplitude, rejected_frame=2, output_files=0)
            continue
        assert result.returncode == 0, result.stderr
        stream = wav.with_suffix(".ac4")
        mp4 = wav.with_suffix(".mp4")
        raw = FILL.raw_packets(stream.read_bytes())
        assert demux(mp4, mp4.read_bytes()) == raw
        bits = Bits(raw[2][:24])
        # 此固定 5.1 TOC 在第 71 位进入索引表（TS103190-2:v1.3.1:6.2.1.9）。
        bits.pos = 71
        bits.expect((2, 2))
        sizes = []
        for _ in range(2):
            extended, low = bits.take(1), bits.take(10)
            high = 0
            if extended:
                high = bits.take(2)
                while bits.take(1):
                    high = (high + 1) * 4 + bits.take(2)
            sizes.append(low + high * 1024)
        toc = (bits.pos + 7) // 8
        assert sum(sizes) == expected and toc + sum(sizes) == len(raw[2])
        drp, lib = render(mp4), lib_pcm(libre, stream)
        assert drp[4800, 0] and lib[2625 + 4800, 0]
        rows[expected] = dict(centre_amplitude=amplitude, frame=2, substream_bytes=sizes,
            toc_bytes=toc, ac4_sha256=sha(stream.read_bytes()), mp4_sha256=sha(mp4.read_bytes()),
            drp_left_at_4800_pcm16=int(drp[4800, 0]), lib_left_at_4800=float(lib[2625 + 4800, 0]))
    return rows


def controls(examples, libre, work):
    sizes = (50 * HOP, 5 * HOP + 1, 80, 160)
    return dict(mirror={n: mirror_controls(examples, libre, work / f"n{n}", n) for n in sizes},
                pulse_edits=timing_controls(examples, libre, work),
                payload=payload_controls(examples, libre, work))


if __name__ == "__main__":
    run(controls)
