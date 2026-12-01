"""用 LFE 单听及同拓扑静音替换核对 DRP 可导出的四种布局。"""

import argparse
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from tempfile import TemporaryDirectory

import numpy as np

from common import (CHANNELS, MANIFEST, DecoderOpenError, pcm_hash, preroll, program,
                    read_track, save, write_sync)


def peaks(pcm):
    return np.abs(pcm.astype("int32")).max(axis=0).tolist()


def measure(layout, mode, downmix, sources, folder):
    row = dict(layout=layout, mode=mode, downmix=downmix)
    outputs = []
    refused = []
    with TemporaryDirectory(dir=folder) as td:
        tmp = Path(td)
        for path, frames, n in sources:
            try:
                outputs.append(program(path, tmp, mode, frames, 2, n, layout, downmix=downmix))
            except DecoderOpenError:
                refused.append(path.stem)
    if refused:
        assert not outputs, (row, refused)
        return dict(row, decoder_open_failed=refused)
    low, on, muted = outputs
    assert np.any(on) and np.any(muted)
    delta = on.astype("int32") - muted
    return dict(row, solo_peak=peaks(low),
                solo_nonzero=np.count_nonzero(low, axis=0).tolist(),
                anchors_peak=peaks(on), anchors_lfe_delta_peak=peaks(delta),
                anchors_lfe_delta_nonzero=np.count_nonzero(delta, axis=0).tolist(),
                solo_pcm16le_sha256=[pcm_hash(c) for c in low.T],
                anchors_pcm16le_sha256=[pcm_hash(c) for c in on.T])


def layouts():
    for layout in CHANNELS:
        for mode in ("objects", "core"):
            yield layout, mode, "lo/ro"
    # 3.1 中固定复杂度为 5.1，只切换核心标志。另测播放器缺省的 5.1.2 复杂度。
    yield "3.1", "full-5.1", "lo/ro"
    yield "3.1", "full-5.1.2", "lo/ro"
    yield "3.1", "core-objects", "lo/ro"
    for downmix in ("lt/rt", "plII", "hp", "sp"):
        for mode in ("objects", "core"):
            yield "2.0", mode, downmix


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("streams", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("--jobs", type=int, default=3)
    args = parser.parse_args()
    source = args.streams.resolve()
    with TemporaryDirectory(dir=args.output.resolve().parent) as td:
        folder = Path(td)
        media = {}
        for codec in ("simple", "aspx"):
            media[codec] = []
            for scene in ("300Hz-even", "anchors-lfe", "anchors-muted"):
                row, = [r for r in MANIFEST if (r["scene"], r["mode"], r["ceiling"]) == (scene, codec, 160)]
                _, packets, n = read_track(source, row)
                path = write_sync(folder / f"{scene}-{codec}.ac4", preroll(packets, 2))
                media[codec].append((path, len(packets), n))

        def run(case):
            codec, layout, mode, downmix = case
            return dict(codec=codec, **measure(layout, mode, downmix, media[codec], folder))

        with ThreadPoolExecutor(max_workers=args.jobs) as pool:
            data = list(pool.map(run, [(codec, *config) for codec in media for config in layouts()]))
    save(args.output, data)
