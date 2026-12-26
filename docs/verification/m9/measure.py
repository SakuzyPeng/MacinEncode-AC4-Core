"""M9 的独立端到端测量。所有中间 PCM 均由调用方的临时工作目录管理。"""

import re
import subprocess
from dataclasses import dataclass
from pathlib import Path

import numpy as np
from audit import Spec, inspect, pcm, sha
from materials import materialize
from readback import BANDS, FILL, Bits, explicit, frequency, levels, paired, parameters
from reference import probe_matrix


@dataclass(frozen=True)
class Tools:
    encoder: Path
    linux: Path
    probe: Path
    cold: Path


def encode_both(tools, scene, work, flags):
    """比较两平台的原始文件；拒绝路径同样必须一致。"""
    results = []
    for platform, exe in (("mac", tools.encoder), ("linux", tools.linux)):
        folder = work / platform
        folder.mkdir()
        cmd = [exe, *flags, scene, folder]
        r = subprocess.run(cmd, capture_output=True, text=True, timeout=1200, check=False)
        files = {ext: folder / (scene.stem + ext) for ext in (".ac4", ".mp4")}
        if r.returncode:
            assert r.returncode == 1 and not list(folder.iterdir()), (cmd, r.returncode, r.stderr)
            results.append((r.stderr.strip(), None))
        else:
            results.append((r.stdout + r.stderr, files))
    (mac, files), (linux, other) = results
    if files is None:
        assert other is None and mac == linux, (mac, linux)
        return mac, None
    assert other is not None, (mac, linux)
    assert mac.replace(str(work / "mac"), "OUTPUT") == linux.replace(str(work / "linux"), "OUTPUT"), (
        mac,
        linux,
    )
    for ext, f in files.items():
        assert f.read_bytes() == other[ext].read_bytes(), (ext, mac, linux)
    return mac, files


def drp(files, tmp, frame_count, length):
    """两种封装各用常规、显式核心和显式对象模式。失败、静音和有声分别登记。"""
    results = {}
    for ext, path in files.items():
        expected = length if ext == ".mp4" else (frame_count + 2) * 2048
        for mode in ("default", "core", "objects"):
            samples, status = FILL.drp_pcm(path, tmp, "m2" if mode == "default" else "ajoc", mode)
            assert status["eos"] and status["crc_report_no"] and not status["error_lines"], (
                mode,
                ext,
                status,
            )
            assert samples.shape == (expected, 6), (ext, mode, expected, samples.shape)
            results[f"{ext[1:]}/{mode}"] = int(np.count_nonzero(samples))
    return results


def sparse_absolute(p, spec):
    """大帧的绝对对照仍按频率差分重写，保留缺席标志，只省略所有数据点中都为零的行。"""
    parts = [f"{p.decor:03b}", "1" * p.decor, "".join(str(int(x)) for x in p.present), f"{len(p.starts):02b}"]
    parts.extend(f"{start:05b}{ramp - 1:06b}" for start, ramp in zip(p.starts, p.ramps, strict=True))
    data = []
    for i, points in enumerate(p.rows):
        if not p.present[i]:
            continue
        q = p.coarse[i]
        masks = []
        for channel in range(spec.width + p.decor):
            kind = "DRY" if channel < spec.width else "WET"
            zero = levels(kind, q) // 2
            masks.append(any(x != zero for point in points for x in point[channel]))
        if all(masks):
            mask = "0"
        else:
            mask = "1" + "".join(str(int(x)) for x in masks)
        parts.append(f"{BANDS.index(p.bands[i]):03b}{int(q)}" + mask)
        for j, point in enumerate(points):
            for channel, (send, line) in enumerate(zip(masks, point, strict=True)):
                if send:
                    kind = "DRY" if channel < spec.width else "WET"
                    data.append(("0" if j else "") + frequency(kind, q, line))
    encoded = "".join(parts) + "1" + "".join(data)
    bits = Bits(b"")
    bits.text = encoded
    # 由独立读端从空状态还原，逐项比较掩码所代表的系数和两个数据点的时序。
    decoded = parameters(bits, spec.objects, spec.bands, "q" in spec.options, None, spec.width)
    assert bits.pos == len(encoded) and decoded.counts[2] == (0, 0)
    for field in ("decor", "starts", "ramps", "present", "bands", "coarse", "rows"):
        assert getattr(p, field) == getattr(decoded, field), field
    return encoded


def control(frame, entry, spec):
    dmx = explicit(frame.dmx, entry, spec.lfe)
    umx = explicit(frame.umx, entry, spec.lfe)
    params = frame.dry.absolute
    extra = len(frame.core) + len(dmx.wire) + 1 + len(frame.dialogue) + len(umx.wire)
    length = 2 + (extra + len(params) + 7) // 8 + len(frame.metadata) + len(frame.presentation)
    sparse = length > 8192
    if sparse:
        params = sparse_absolute(frame.dry, spec)
    return frame.with_parameters(dmx, params, umx), sparse


def cold_check(exe, spec, raw, entries, parsed):
    """用原始量化核心和独立重编码的绝对侧信息从每个真实入口解到下一入口。"""
    points = set(entries)
    reference, sparse = zip(*(control(f, k in points, spec) for k, f in enumerate(parsed)), strict=True)
    pair = paired(raw, reference, entries)
    for mode, n in [("core", spec.width), ("full", spec.objects)]:
        proc = subprocess.run(
            [exe, mode, str(n + spec.lfe), "--settled-resends"], input=pair, capture_output=True, check=False
        )
        assert proc.returncode == 0 and list(map(int, proc.stdout.split())) == [len(raw), len(entries)], (
            mode,
            proc.stderr,
        )

    return sum(sparse)


def validate(tools, spec: Spec, files, log, tmp, samples, *, playback=True):
    prefix = tmp / "decoded"
    raw, entries, parsed = inspect(tools.probe, files[".ac4"], spec, prefix)
    assert len(raw) == (3392 + samples + 2047) // 2048
    counts = np.sum([f.dry.counts for f in parsed], axis=0)
    for j, kind in enumerate(("dry", "wet")):
        if j and not parsed[0].dry.decor:
            continue
        match = re.search(rf"(\d+) bytes of {kind} codewords", log)
        if match:
            assert int(match[1]) == (int(counts[0, j]) + 7) // 8
    compact = cold_check(tools.cold, spec, raw, entries, parsed)
    total = len(raw)
    signals = []
    row = {
        "hashes": {ext: sha(path.read_bytes()) for ext, path in files.items()},
        "frames": total,
        "entries": entries,
        "dry_bits": int(counts[0, 0]),
        "wet_bits": int(counts[0, 1]),
    }
    if compact:
        row["sparse_reference_frames"] = compact
    if playback:
        row["drp_nonzero"] = drp(files, tmp, total, samples)
    for mode, count in (("core", spec.width), ("objects", spec.objects)):
        data = pcm(prefix, count + int(spec.lfe), total, mode)[:, 3361 : 3361 + samples]
        row[mode + "_sha256"] = sha(data.tobytes())
        signals.append(data)
    return row, signals, parsed


def run_scene(tools, tmp, voices, spec, flags=(), low=None, *, playback=True):
    s = materialize(tmp / "scene", voices, low)
    assert spec.lfe == (low is not None) and spec.objects == len(voices)
    command = ["--core-channels", str(spec.width), "--bands", str(spec.bands)]
    if spec.mode == "aspx":
        command += ["--aspx"]
    if spec.rate:
        command += ["--cbr", str(spec.rate)]
    command += flags
    log, files = encode_both(tools, s, tmp, command)
    if files is None:
        raise ValueError((command, log))
    return validate(tools, spec, files, log, tmp, len(voices[0].signal), playback=playback)


def markers(data, freqs, amp, *, must_match=True):
    mat, missing = probe_matrix(data, freqs)
    if must_match:
        assert not missing, (missing, mat)
    rms = np.diag(mat)
    level = 20 * np.log10(np.maximum(rms, 1e-12) / amp)
    leak = 20 * np.log10(np.maximum((mat - np.diag(rms)).max(axis=1), 1e-12) / amp)
    return {
        "wrong": missing,
        "max_level_error_db": float(np.max(abs(level))),
        "max_leak_db": float(np.max(leak)),
    }
