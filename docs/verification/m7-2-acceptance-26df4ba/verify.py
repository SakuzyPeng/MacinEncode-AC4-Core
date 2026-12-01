"""编码并验收 M7-2 的跨平台样本、绝对参数对照、冷启 PCM 与元数据。"""

import argparse
from concurrent.futures import ThreadPoolExecutor
from dataclasses import replace
from pathlib import Path
import re
import struct
import subprocess
from tempfile import TemporaryDirectory

import numpy as np

from matrix import Case, HERE, encode, encode_trial, matrix, prepare
from access import FILL, check_dsi, load_module, sample_table, save, sha, trace
from side import read_frame

FIXES = load_module("m72_fixes", HERE.parent / "m7-2-fixes-558bc3d/check.py")


def media(folder):
    sync, = folder.glob("*.ac4")
    return {".ac4": sync, ".mp4": sync.with_suffix(".mp4")}


def pcm_checks(actual, control, tmp, n, samples):
    hashes = {}
    for ext in (".ac4", ".mp4"):
        for mode in ("core", "objects"):
            a = FIXES.drp_pcm(actual[ext], tmp, mode)
            b = FIXES.drp_pcm(control[ext], tmp, mode)
            expected = ((n + 2) * 2048 if ext == ".ac4" else samples, 6)
            assert a.shape == b.shape == expected, (ext, mode, a.shape, b.shape)
            if not np.array_equal(a, b):
                sample, ch = np.argwhere(a != b)[0]
                raise ValueError(f"DRP {ext} {mode} 采样 {sample} 声道 {ch}: {a[sample, ch]} / {b[sample, ch]}")
            hashes[f"drp{ext}_{mode}"] = sha(a.astype("<i2", copy=False).tobytes())
    return hashes


def paired(raws, controls, entries):
    entry_set = set(entries)
    return b"".join(struct.pack("<BI", k in entry_set, len(a)) + a + struct.pack("<I", len(b)) + b
                    for k, (a, b) in enumerate(zip(raws, controls, strict=True)))


def mux(raws, pack, case, tmp, name):
    files = {ext: tmp / (name + ext) for ext in (".ac4", ".mp4")}
    files[".ac4"].write_bytes(b"".join(map(FILL.sync, raws)))
    packets = b"".join(struct.pack("<I", len(raw)) + raw for raw in raws)
    files[".mp4"].write_bytes(subprocess.check_output(
        [pack, str(case.objects), str(case.lfe).lower(), str(case.samples)], input=packets))
    return files


def verify_aba(frame, previous, case):
    # 帧原点为 −2048。输入 12416 和 12672 对应第 7 帧的 128 和 384。
    obj = int(case.lfe)
    a, b = (-6, (0, 0, 0)), (-12, (62, 0, 0))
    assert previous.held[obj] == a
    blocks = [(t, r, p[obj]) for t, r, p in frame.umx.blocks]
    flags = [row[obj] for row in frame.umx.flags]
    assert blocks == [(0, 0, a), (128, 0, b), (384, 0, a)], blocks
    assert flags == [(True, True), (False, False), (False, False)], flags
    return dict(previous=a, blocks=blocks, reuse=flags)


def decoder_updates(folder, case):
    """核对 ICLForge 交付给渲染器的实际更新；解码延迟使部分更新落在后一个输出帧。"""
    obj = int(case.lfe)
    gains = [line.split() for line in (folder / "icl.events").read_text().splitlines()]
    positions = [line.split() for line in (folder / "icl.positions").read_text().splitlines()]
    updates = []
    for g, p in zip(gains, positions, strict=True):
        assert g[:3] == p[:3]
        if int(g[1]) == obj:
            updates.append((int(g[2]), int(g[3]), "-inf" if g[4] == "-inf" else float(g[4]),
                            tuple(map(float, p[3:]))))
    if case.scene == "aba":
        left, right = (0, 0, 0), (1, 0, 0)
        expected = [(13601, 0, -6, left), (15649, 0, -6, left),
                    (15777, 0, -12, right), (16033, 0, -6, left)]
    else:
        centre = (0.5, 0, 0)
        expected = [(1313, 0, "-inf", centre), (3377, 0, "-inf", centre),
                    (5361, 599, -6, centre), (5409, 551, -6, centre), (7457, 0, -6, centre)]
    observed = [u for u in updates if expected[0][0] <= u[0] <= expected[-1][0]]
    assert observed == expected, (case.key, observed)
    return observed


def verify_one(case, args, tmp):
    actual = media(args.work / "mac" / case.key)
    linux = media(args.work / "linux" / case.key)
    for ext, path in actual.items():
        assert path.read_bytes() == linux[ext].read_bytes(), (case.key, ext)
    row = dict(hashes={ext: sha(path.read_bytes()) for ext, path in actual.items()})
    raws, entries = FIXES.packets(actual)
    n = len(raws)
    assert n == (3392 + case.samples + 2047) // 2048
    dsi, table = sample_table(actual[".mp4"].read_bytes(), n)
    assert entries == table and entries[0] == 0
    if case.kbps:
        rate = case.kbps * 1000
        check_dsi(dsi, rate, case.objects)
        assert [len(raw) for raw in raws] == [2 * (k + 1) * rate // 375 - 2 * k * rate // 375 for k in range(n)]

    explicit = case.explicit()
    if case.budget_boundary:
        required = {("simple", False): 847, ("simple", True): 865, ("aspx", False): 867, ("aspx", True): 884}
        text = f"frame 2 needs at least {required[case.mode, case.lfe]} bytes at every scale factor offset, more than its 683-byte constant-rate budget"
        assert all((folder[".ac4"].parent / "explicit-budget.txt").read_text() == text for folder in (actual, linux))
        # 只从较宽预算的模板取逐帧显式 OAMD，核心和 dry 仍全部来自 128 kbps 的正式输出。
        explicit = replace(explicit, kbps=256)
        row.update(explicit_128_rejection=text, oamd_template_kbps=256)
    encode(explicit, args.encoder, args.inputs, args.work, tmp / "template")
    template_media = media(tmp / "template")
    templates, template_entries = FIXES.packets(template_media)
    assert entries == template_entries
    fields = trace(args.seek, raws, entries, case)
    template_fields = trace(args.seek, templates, entries, explicit)

    controls, expected = [], []
    state, cold, template_state = {}, {}, {}
    dry_digest = bytearray()
    core_digest = bytearray()
    totals = dict(dry_bits=0, time_rows=0, sparse_objects=0, absent_objects=0,
                  recovered_on_dependent=0, core_omissions=0, upmix_omissions=0,
                  basic_reuse=0, render_reuse=0, core_differs_from_reencode=0)
    pending = False
    altered_update = None
    for k, (raw, ref, info, ref_info) in enumerate(zip(raws, templates, fields, template_fields, strict=True)):
        entry = k in entries
        if entry:
            cold = {}
        template = read_frame(ref, ref_info, k, explicit, template_state, entry)
        pending = pending or k == 1 or k % case.interval == 0
        possible = all(o.blocks[0][:2] == (0, 0) for o in (template.dmx, template.umx))
        assert entry == (pending and possible), (k, "候选顺延")
        pending = pending and not entry
        previous_umx = state.get("umx")
        frame = read_frame(raw, info, k, case, state, entry)
        fresh = read_frame(raw, info, k, case, cold, entry)
        assert (fresh.dry.rows, fresh.dry.present, fresh.dmx, fresh.umx) == (
            frame.dry.rows, frame.dry.present, frame.dmx, frame.umx), (k, "冷启还原")
        if case.scene == "aba" and k == 7:
            row["aba"] = verify_aba(frame, previous_umx, case)
            if case == Case("aba", kbps=128, interval=6):
                # 两次跳变的回跳从 u=384 移到 416；保持同一核心和各块属性，检验时序比较。
                wire = template.umx.wire
                assert wire.startswith("10" + "011" + "00000000" + "00010000" + "00110000")
                late = replace(template.umx, wire=wire[:21] + "001101" + wire[27:])
                altered_update = (k, frame.with_parameters(template.dmx, frame.dry.absolute, late))
        if case == Case("ramp", kbps=128) and k == 2:
            # 同一目标在 u=32 多发一次零时长更新，原定的 551 采样斜坡尚未走完。
            wire = template.umx.wire
            timing = "000000" + "110" + f"{551:011b}"
            assert wire.startswith("10" + "001" + timing)
            block = wire[5 + len(timing):]
            shortened = replace(template.umx, wire="10" + "010" + timing + "00000100" + block + block)
            altered_update = (k, frame.with_parameters(template.dmx, frame.dry.absolute, shortened))
        absolute = frame.absolute(template)
        if not case.kbps:
            assert absolute == ref, (k, "固定量化的对照应逐位重建显式帧")
        controls.append(absolute)
        indices = b"".join(r for matrix in frame.dry.rows for r in matrix)
        core_hash = sha(frame.core.encode("ascii"))
        expected.append((core_hash, sha(indices), template.dmx.blocks, template.umx.blocks))
        core_digest.extend(bytes.fromhex(core_hash))
        dry_digest.extend(indices)
        totals["dry_bits"] += frame.dry.bits
        totals["time_rows"] += frame.dry.time_rows
        totals["absent_objects"] += frame.dry.present.count(False)
        totals["sparse_objects"] += sum(mask is not None for mask in frame.dry.sparse_masks)
        totals["recovered_on_dependent"] += frame.dry.returning_objects if not entry else 0
        totals["core_differs_from_reencode"] += case.kbps == explicit.kbps and frame.core != template.core
        totals["core_omissions"] += not frame.dmx.blocks
        totals["upmix_omissions"] += not frame.umx.blocks
        for oamd in (frame.dmx, frame.umx):
            for block in oamd.flags:
                for basic, render in block:
                    totals["basic_reuse"] += basic is True
                    totals["render_reuse"] += render is True
    log = (actual[".ac4"].parent / "encoder.log").read_text()
    assert int(re.search(r"\((\d+) bytes of dry codewords\)", log)[1]) == (totals["dry_bits"] + 7) // 8
    assert f"dry parameter bands {case.bands}" in log
    if case.automatic:
        assert ("automatic, accepted tier" if case.bands == 7 else "automatic, no accepted tier") in log

    # 再次独立解析实际交给解码器的绝对对照，逐帧确认全部核心位、dry 索引和两份显式 OAMD。
    rebuilt = replace(explicit, kbps=0)
    restored = {}
    for k, (raw, info) in enumerate(zip(controls, trace(args.seek, controls, entries, rebuilt), strict=True)):
        frame = read_frame(raw, info, k, rebuilt, restored, k in entries)
        indices = b"".join(r for matrix in frame.dry.rows for r in matrix)
        assert (sha(frame.core.encode("ascii")), sha(indices), frame.dmx.blocks, frame.umx.blocks) == expected[k]

    control_media = mux(controls, args.pack, case, tmp, "absolute")
    assert FIXES.packets(control_media) == (controls, entries)
    row["pcm"] = pcm_checks(actual, control_media, tmp, n, case.samples)
    pair = paired(raws, controls, entries)
    for mode, objects in (("core", 5 + case.lfe), ("full", case.objects + case.lfe)):
        run = subprocess.run([args.cold, mode, str(objects), "--settled-resends"], input=pair, capture_output=True)
        if run.returncode or run.stdout.decode().split() != [str(n), str(len(entries))]:
            raise ValueError(f"ICLForge {mode}: {run.stderr.decode()}")
    output = FIXES.forge_pcm(raws, tmp, case.objects + case.lfe)
    if case.scene in ("aba", "ramp"):
        row["decoder_updates"] = decoder_updates(tmp, case)
    assert output == FIXES.forge_pcm(controls, tmp, case.objects + case.lfe)
    row["pcm"]["forge_objects"], row["pcm"]["forge_mix"] = map(sha, output)
    row.update(frames=n, entries=entries, core_sha256=sha(core_digest), dry_sha256=sha(dry_digest),
               absolute_ac41_sha256=sha(control_media[".ac4"].read_bytes()), **totals)
    if case == Case("noise15", kbps=128):
        assert totals["core_differs_from_reencode"] and totals["time_rows"]
        wrong = subprocess.run([args.cold, "full", "15", "--settled-resends"],
                               input=paired(raws, templates, entries), capture_output=True)
        assert wrong.returncode and re.search(rb"object \d+ sample \d+", wrong.stderr), wrong.stderr
        row["different_core_negative"] = wrong.stderr.decode().strip()
    if altered_update is not None:
        incorrect = controls.copy()
        index, changed = altered_update
        incorrect[index] = changed
        wrong = subprocess.run([args.cold, "full", "1", "--settled-resends"],
                               input=paired(raws, incorrect, entries), capture_output=True)
        assert wrong.returncode and b"absolute reference changes trajectory" in wrong.stderr, wrong.stderr
        key = "late_update_negative" if case.scene == "aba" else "unfinished_ramp_negative"
        row[key] = wrong.stderr.decode().strip()
    return row


def run():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("action", choices=["prepare", "encode", "verify"])
    p.add_argument("work", type=lambda s: Path(s).resolve())
    p.add_argument("inputs", type=lambda s: Path(s).resolve())
    for name in ("encoder", "seek", "forge", "cold", "pack"):
        p.add_argument("--" + name, type=lambda s: Path(s).resolve())
    p.add_argument("--platform", choices=["mac", "linux"])
    p.add_argument("--case", action="append", dest="keys")
    p.add_argument("--jobs", type=int, default=3)
    args = p.parse_args()
    if args.action == "prepare":
        prepare(args.inputs, args.work)
        return
    cases = matrix()
    if args.keys:
        cases = [c for c in cases if c.key in args.keys]
        assert len(cases) == len(set(args.keys)), "未知 case"
    if args.action == "encode":
        assert args.encoder and args.platform
        out = args.work / args.platform
        out.mkdir(exist_ok=True)
        with ThreadPoolExecutor(args.jobs) as jobs:
            list(jobs.map(lambda c: encode_trial(c, args.encoder, args.inputs, args.work, out / c.key), cases))
        return
    assert all((args.encoder, args.seek, args.forge, args.cold, args.pack))
    FILL.FORGE = args.forge
    rows = args.work / "rows"
    rows.mkdir(exist_ok=True)

    def verify(c):
        try:
            with TemporaryDirectory(dir=args.work) as td:
                result = verify_one(c, args, Path(td))
            save(rows / (c.key + ".json"), result)
            print(c.key, result["frames"], len(result["entries"]), flush=True)
        except Exception as exc:
            raise RuntimeError(c.key) from exc

    with ThreadPoolExecutor(args.jobs) as jobs:
        list(jobs.map(verify, cases))


if __name__ == "__main__":
    run()
