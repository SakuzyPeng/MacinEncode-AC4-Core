"""逐帧读回余量细化结果，把统一偏移的 dry 放回细化核心，实解三个对照。"""

import argparse
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass
import json
from pathlib import Path
import struct
import subprocess
from tempfile import TemporaryDirectory

import numpy as np

from encode import M7, check_inputs, matrix
from access import dry_bits
from audio import FRAME, SPEAKERS, render
from cases import save, sha
from quality import references, snr
from structure import FILL, check_dsi, demux, sample_table


@dataclass
class Frame:
    prefix: str
    core: str
    core_oamd: str
    dry: str
    upmix: str
    metadata: bytes
    presentation: bytes
    indices: bytes
    factors: list
    fill: int

    def unpadded(self, dry):
        bits = self.core + self.core_oamd + dry + self.upmix
        bits += "0" * (-len(bits) % 8)
        payload = int(bits, 2).to_bytes(len(bits) // 8, "big")
        audio = (len(payload) << 1).to_bytes(2, "big") + payload + self.metadata
        sizes = [len(audio), len(self.presentation)]
        assert sum(sizes) <= 8192
        return FILL.make_toc(self.prefix, sizes) + audio + self.presentation


def inspect(c, raws, seek):
    packets = b"".join(struct.pack("<BI", 1, len(raw)) + raw for raw in raws)
    trace = subprocess.run([seek], input=packets, capture_output=True, check=True).stdout.decode()
    frames = []
    for k, (raw, group) in enumerate(zip(raws, trace.split("H ")[1:], strict=True)):
        header, *fields = group.splitlines()
        number, entry, low, down, up, count = map(int, header.split())
        assert (number, entry, low, down, up) == (k, 1, 0, 5, c.objects) and count > 0
        prefix, toc, (audio, presentation), fill = FILL.split(raw, c.mode, k)
        assert prefix[21] == "1" and prefix[12:16] == "1000"
        size, more = divmod(int.from_bytes(audio[:2], "big"), 2)
        assert not more
        payload = "".join(f"{b:08b}" for b in audio[2:2 + size])
        values = {}
        for line in fields:
            _, pos, width, value, name = line.split()
            values.setdefault(name, []).append((int(pos) - 8 * (len(toc) + 2), int(value)))
        assert values["b_some_signals_inactive"] == [(0, 0)]
        assert values["var_codec_mode"][0][1] == int(c.mode == "aspx")
        (core_end, timing), = values["b_dmx_timing"]
        (extension, flag), = values["b_oamd_extension_present"]
        assert timing == 1 and flag == 0
        start = extension + 1
        end, _, _, _, _, indices, dry = dry_bits(payload, start, c, [False] * c.objects)
        assert dry == payload[start:end]
        # 最后一个动态对象的 add_per_object_md 为 0x80，紧接音频数据的字节对齐。
        last_trim, disabled = values["b_obj_trim_disable"][-1]
        stop = last_trim + 8
        assert disabled == 1 and payload[last_trim:stop] == "10000000"
        assert 0 <= len(payload) - stop <= 7 and not payload[stop:].strip("0")
        factors = [v for _, v in values["reference_scale_factor"]]
        assert len(factors) == 5
        if k == len(raws) - 1:
            assert [v for _, v in values["max_sfb"]] == [0] * 5
        f = Frame(prefix, payload[:core_end], payload[core_end:start], dry, payload[end:stop],
                  audio[2 + size:], presentation, indices, factors, fill)
        assert f.unpadded(f.dry) + bytes(fill) == raw
        frames.append(f)
    return frames


def read_track(c, folder, seek):
    ac4, mp4 = (folder / ("scene." + ext) for ext in ("ac4", "mp4"))
    stream, iso = ac4.read_bytes(), mp4.read_bytes()
    raws = FILL.raw_packets(stream)
    assert len(raws) == (c.samples + 3392 + FRAME - 1) // FRAME and demux(mp4, iso) == raws
    dsi, entries = sample_table(iso, len(raws))
    check_dsi(dsi, c.rate * 1000, c.objects)
    assert entries == list(range(len(raws)))
    for k, raw in enumerate(raws):
        assert len(raw) == (k + 1) * 2000 * c.rate // 375 - k * 2000 * c.rate // 375
    frames = inspect(c, raws, seek)
    return raws, frames, dict(ac41_sha256=sha(stream), mp4_sha256=sha(iso),
                              dry_indices_sha256=sha(b"".join(f.indices for f in frames)),
                              fill_bytes=sum(f.fill for f in frames))


def decode(c, raws, tmp):
    # 三帧预卷保持 128/256 kbps 的整字节预算周期。静音末帧在 inspect 中核对过。
    last = FILL.split(raws[-1], c.mode, len(raws) - 1)
    quiet = last[1] + b"".join(last[2])
    assert len(quiet) <= min(map(len, raws[:3]))
    preroll = [quiet.ljust(len(raw), b"\0") for raw in raws[:3]]
    stream = bytearray()
    for k, raw in enumerate([*preroll, *raws]):
        word = (int.from_bytes(raw[:2], "big") & 0xc00f) | (k << 4)
        stream.extend(FILL.sync(word.to_bytes(2, "big") + raw[2:]))
    path = tmp / "preroll.ac4"
    path.write_bytes(stream)
    pcm = {}
    for mode in ("core", "objects"):
        all_pcm = render(path, tmp, mode, (len(raws) + 5) * FRAME)
        start = 3 * FRAME + 3392
        pcm[mode] = all_pcm[start:start + c.samples].T.copy()
    report = FILL.iclforge(raws, tmp, c.objects)
    all_objects = np.fromfile(tmp / "icl.ess", dtype="<f4").reshape(len(raws), c.objects, FRAME)
    pcm["essence"] = all_objects.transpose(1, 0, 2).reshape(c.objects, -1)[:, 3361:3361 + c.samples].copy()
    return pcm, report


def score(c, inputs, pcm):
    objects, downmix = references(inputs, c.scene)
    channels = [ch for _, ch in SPEAKERS]
    core = pcm["core"][channels].astype(float) / 32768
    mix = pcm["objects"][channels].astype(float) / 32768
    obj = [snr(x, y) for x, y in zip(objects, pcm["essence"], strict=True)]
    result = dict(object_snr_db=np.round(obj, 6).tolist(), object_mean_db=round(float(np.mean(obj)), 6),
                  object_min_db=round(min(obj), 6), drp_core_pooled_db=round(snr(downmix, core), 6),
                  drp_objects_pooled_db=round(snr(downmix, mix), 6))
    if c.scene == "shared":
        # 强对象在后排正中，Ls-Rs 用于观察弱对象；两路都用同一未量化下混作参照。
        left, right = 3, 4
        delta = downmix[left] - downmix[right]
        output = mix[left] - mix[right]
        for name, w in (("first", slice(0, FRAME)), ("steady", slice(16384, 32768)), ("last", slice(-FRAME, None))):
            result[name] = dict(weak_object_db=round(snr(objects[0, w], pcm["essence"][0, w]), 6),
                                drp_objects_ls_minus_rs_db=round(snr(delta[w], output[w]), 6))
    return result


def differences(a, b):
    return {k: int(np.count_nonzero(a[k] != b[k])) for k in a}


def compare(c, inputs, work, seek, historical, qualities):
    tracks, parts, results = {}, {}, {}
    for policy in ("uniform", "refined"):
        tracks[policy], parts[policy], results[policy] = read_track(c, work / c.key / policy, seek)
    base, fine = parts["uniform"], parts["refined"]
    assert results["uniform"]["dry_indices_sha256"] == historical[c.key]["dry_indices_sha256"]
    assert tracks["uniform"][-1] == tracks["refined"][-1]
    changed_core, changed_dry, index_diffs, frozen = [], [], [], []
    for k, (u, f) in enumerate(zip(base, fine, strict=True)):
        assert (u.prefix, u.core_oamd, u.upmix, u.metadata, u.presentation) == (
            f.prefix, f.core_oamd, f.upmix, f.metadata, f.presentation)
        assert all(a - b in (0, 1) for a, b in zip(u.factors, f.factors, strict=True))
        if u.core != f.core:
            changed_core.append(k)
        count = sum(a != b for a, b in zip(u.indices, f.indices, strict=True))
        if count:
            assert u.core != f.core
            changed_dry.append(k)
        index_diffs.append(count)
        frozen.append(f.unpadded(u.dry))
    sizes = list(map(len, tracks["refined"]))
    over = [max(0, len(raw) - n) for raw, n in zip(frozen, sizes, strict=True)]
    if any(over):
        # 诊断流把细化核心的两种 dry 都放入相同的 8000 字节帧，核对单改填充的 PCM。
        sizes = [8000] * len(frozen)
        tracks["padding_control"] = [b.ljust(n, b"\0") for b, n in zip(tracks["refined"], sizes, strict=True)]
    assert all(len(b) <= n for b, n in zip(frozen, sizes, strict=True))
    tracks["frozen"] = [b.ljust(n, b"\0") for b, n in zip(frozen, sizes, strict=True)]
    readback = inspect(c, tracks["frozen"], seek)
    for u, f, h in zip(base, fine, readback, strict=True):
        assert (h.core, h.indices, h.core_oamd, h.upmix) == (f.core, u.indices, f.core_oamd, f.upmix)

    decoded = {}
    with TemporaryDirectory(dir=work) as folder:
        for policy, raws in tracks.items():
            decoded[policy], report = decode(c, raws, Path(folder))
            if policy == "uniform":
                meta = report["positions_sha256"], report["gain_events_sha256"]
                assert report["essence_f32le_sha256"] == qualities[c.key]["pcm_sha256"]["icl_objects"]
            assert (report["positions_sha256"], report["gain_events_sha256"]) == meta
            if policy == "padding_control":
                assert not any(differences(decoded["refined"], decoded[policy]).values())
                continue
            row = results.setdefault(policy, {})
            row.update(score(c, inputs, decoded[policy]))
            row["icl_full_essence_sha256"] = report["essence_f32le_sha256"]
            row["drp_program_pcm16le_sha256"] = {
                mode: sha(decoded[policy][mode].T.astype("<i2", copy=False).tobytes()) for mode in ("core", "objects")
            }
    assert np.allclose(results["uniform"]["object_snr_db"], qualities[c.key]["object_snr_db"], rtol=0, atol=0.00000051)
    only_dry = differences(decoded["frozen"], decoded["refined"])
    assert only_dry["core"] == 0
    if not changed_dry:
        assert not any(only_dry.values())
    result = dict(frames=len(base), core_changed_frames=len(changed_core), dry_changed_frames=len(changed_dry),
                  dry_changed_indices=sum(index_diffs), frozen_over_budget_frames=sum(x > 0 for x in over),
                  frozen_max_excess_bytes=max(over), uniform_to_refined_changed_values=differences(decoded["uniform"], decoded["refined"]),
                  frozen_to_refined_changed_values=only_dry, tracks=results)
    if c.scene == "shared":
        result["changed_frame_indices"] = changed_core
        result["steady_changed_values"] = {
            k: int(np.count_nonzero(samples[:, 16384:32768] != decoded["uniform"][k][:, 16384:32768]))
            for k, samples in decoded["refined"].items()
        }
    return result


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for arg in ("inputs", "work", "seek", "forge"):
        parser.add_argument(arg, type=Path)
    parser.add_argument("--jobs", type=int, default=2)
    args = parser.parse_args()
    inputs, work = args.inputs.resolve(), args.work.resolve()
    check_inputs(inputs)
    FILL.FORGE = args.forge.resolve()
    history = json.loads((M7 / "structure.json").read_text())["tracks"]
    quality = json.loads((M7 / "quality.json").read_text())["tracks"]
    with ThreadPoolExecutor(args.jobs) as pool:
        cases = matrix()
        rows = pool.map(lambda c: compare(c, inputs, work, args.seek.resolve(), history, quality), cases)
        save(work / "shared.json", {c.key: row for c, row in zip(cases, rows, strict=True)})
