"""独立构造 ADR-0010 的 28 线低频边界参照。复查四种动态布局的两份 LFE 和时间原点。"""

import argparse
from concurrent.futures import ThreadPoolExecutor
from dataclasses import replace
from functools import lru_cache
from pathlib import Path
from tempfile import TemporaryDirectory

import numpy as np
from audit import Spec, minimum, packets, save, sha
from extensions import snr
from materials import RATE, Voice, materialize
from measure import Tools, encode_both, validate
from readback import FILL
from scipy.signal.windows import kaiser_bessel_derived

N = 2048


@lru_cache(None)
def ideal():
    # TS103190-1:v1.4.1:5.5.2、5.5.3。直接取余弦基函数的前 28 行，不调用生产 FFT。
    w = kaiser_bessel_derived(2 * N, 3 * np.pi)
    t = np.arange(2 * N) + 0.5 + N / 2
    basis = np.cos(np.pi / N * np.outer(np.arange(28) + 0.5, t)) * w
    x = (10 ** (-6 / 20) * np.cos(2 * np.pi * 300 * (np.arange(102400) + 0.5) / RATE)).astype("<f4")
    padded = np.pad(x.astype(float), (N, N))
    y = np.zeros_like(padded)
    for start in range(0, len(padded) - N, N):
        part = padded[start : start + 2 * N]
        y[start : start + 2 * N] += (2 / N) * (basis.T @ (basis @ part))
    reference = x.astype(float)
    reference[:N] = y[N : 2 * N]
    reference[-N:] = y[-2 * N : -N]
    assert 18 < snr(x[:N].astype(float), reference[:N]) < 19
    assert 19 < snr(x[-N:].astype(float), reference[-N:]) < 20
    return x, reference


def quality(x, reference, pcm):
    frames = [snr(q, v) for q, v in zip(reference.reshape(-1, N), pcm.reshape(-1, N), strict=True)]
    raw = [snr(x[s].astype(float), pcm[s]) for s in [slice(0, N), slice(-N, None)]]
    assert min(frames) > 20, (min(frames), frames[0], frames[-1])
    return {
        "snr_db": snr(reference, pcm),
        "min_frame_db": min(frames),
        "bounded_edges_db": [frames[0], frames[-1]],
        "original_edges_db": raw,
    }


def drp(path, tmp, mode, length):
    signal, state = FILL.drp_pcm(path, tmp, "ajoc", mode)
    assert state["eos"] and state["crc_report_no"] and not state["error_lines"]
    assert signal.shape == (length, 6)
    return signal


def check(tools, work, width, aspx, gaussian):
    n = 48000 if gaussian else 102400
    if gaussian:
        low = (0.5 * np.exp(-0.5 * ((np.arange(n) - 28800) / 127) ** 2)).astype("<f4")
    else:
        low, reference = ideal()
    md = minimum(width, 1) if width != 11 else 4
    spec = Spec(width, 1, md, True, "aspx" if aspx else "simple")
    flags = ["--core-channels", str(width), "--md-compat", str(md)]
    if aspx:
        flags += ["--aspx"]
    with TemporaryDirectory(dir=work) as folder:
        tmp = Path(folder)
        path = materialize(tmp / "input", [Voice(np.zeros(n), (0, 1, 0))], low)
        log, files = encode_both(tools, path, tmp, flags)
        assert files, log
        row, (core, objects), parsed = validate(tools, spec, files, log, tmp, n, playback=False)
        assert np.array_equal(core[0], objects[0]) and not objects[1:].any()
        # A-SPX 在零谱上也可能合成低幅噪声。保留严格零值结果，另用无 LFE 配对隔离 LFE 的影响。
        row["fullband_core_digital_zero"] = not bool(core[1:].any())
        row["fullband_core_peak"] = float(np.max(abs(core[1:])))
        if not aspx:
            assert row["fullband_core_digital_zero"]
        baseline = tmp / "without"
        baseline.mkdir()
        clean = materialize(baseline / "input", [Voice(np.zeros(n), (0, 1, 0))])
        text, original = encode_both(tools, clean, baseline, flags)
        assert original, text
        other, (core_zero, obj_zero), _ = validate(
            tools, replace(spec, lfe=False), original, text, baseline, n, playback=False
        )
        assert np.array_equal(core[1:], core_zero)
        assert np.array_equal(objects[1:], obj_zero)
        row.update(without_lfe=other["hashes"], fullband_identical=True)
        for f in parsed:
            for track in (f.dmx, f.umx):
                assert all(block[2][0] == (0, None) for block in track.blocks)
        raw = FILL.raw_packets(files[".ac4"].read_bytes())
        traces = packets(tools.probe, raw, row["entries"])
        assert all(t.entry for t in traces)
        max_sfb = max(t.get("max_sfb")[0][1] for t in traces)
        assert max_sfb <= 7 and traces[-1].get("max_sfb")[0][1] == 0
        row.update(input_sha256=sha(low.tobytes()), max_lfe_sfb=max_sfb, level=md)
        result = core[0].astype(float)
        if gaussian:
            row["icl_peak"] = int(np.argmax(abs(result)))
            assert row["icl_peak"] == 28800
        else:
            row["icl"] = quality(low, reference, result)
        # 末帧的全带及 LFE 均静音，OAMD 与起始值相同。只给离线 DRP 对照另加两个预卷帧。
        assert all(value == 0 for _, value in traces[-1].get("max_sfb"))
        preroll = tmp / "lead.ac4"
        sync = []
        for k, packet in enumerate([raw[-1], raw[-1], *raw]):
            tag = (int.from_bytes(packet[:2], "big") & 0xC00F) | (k << 4)
            sync.append(FILL.sync(tag.to_bytes(2, "big") + packet[2:]))
        preroll.write_bytes(b"".join(sync))
        for mode in ("core", "objects"):
            decoded = drp(preroll, tmp, mode, (len(raw) + 4) * N)[7488 : 7488 + n]
            assert not np.delete(decoded, 3, axis=1).any()
            if mode == "core":
                control = decoded.copy()
            else:
                assert np.array_equal(control, decoded)
            rendered = decoded[:, 3].astype(float) / 32768
            if gaussian:
                mp4 = drp(files[".mp4"], tmp, mode, n)
                row[f"drp_{mode}_peaks"] = [int(np.argmax(abs(rendered))), int(np.argmax(abs(mp4[:, 3])))]
                assert row[f"drp_{mode}_peaks"] == [28797, 28797]
            else:
                row[f"drp_{mode}"] = quality(low, reference, rendered)
        row["drp_prerolled_lfe"] = sha(control[:, 3].tobytes())
        row["icl_lfe"] = sha(core[0].tobytes())
        return row


def run(tools, work, width):
    rows = {}
    for gaussian in [False, True]:
        tag = "impulse" if gaussian else "cosine"
        for aspx in [False, True]:
            key = f"{width}/{tag}/" + ("aspx" if aspx else "simple")
            row = check(tools, work, width, aspx, gaussian)
            rows[key] = row
            if not aspx:
                before = row
            else:
                for name in ("drp_prerolled_lfe", "icl_lfe"):
                    assert row[name] == before[name]
            print(key, "ok", flush=True)
    return rows


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    for name in ("encoder", "linux", "probe", "cold", "work", "output"):
        p.add_argument(name, type=lambda x: Path(x).resolve())
    a = p.parse_args()
    tools = Tools(a.encoder, a.linux, a.probe, a.cold)
    with ThreadPoolExecutor(2) as pool:
        rows = {k: v for r in pool.map(lambda n: run(tools, a.work, n), (5, 7, 9, 11)) for k, v in r.items()}
    for name in ("drp_prerolled_lfe", "icl_lfe"):
        for signal in ("cosine", "impulse"):
            assert len({r[name] for k, r in rows.items() if signal in k}) == 1
    save(a.output, rows)
