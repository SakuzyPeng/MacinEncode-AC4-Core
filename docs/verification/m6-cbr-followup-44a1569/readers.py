"""在同一组 M6 样流上分别读取 DSI、轨道统计和 AC41 同步流统计。"""

import argparse
import json
import re
import subprocess
import sys
from pathlib import Path
from tempfile import TemporaryDirectory
from xml.etree import ElementTree

BASE = Path(__file__).resolve().parents[1] / "m6-acceptance-863bd0f"
sys.path.insert(0, str(BASE))
from replay import save, sha
from structure import FILL, check_dsi, demux, sample_table


def output(*args):
    return subprocess.check_output(args, stderr=subprocess.STDOUT, text=True)


def mediainfo(path):
    tracks = json.loads(output("mediainfo", "--Full", "--Output=JSON", path))["media"]["track"]
    audio, = (t for t in tracks if t["@type"] == "Audio")
    trace = output("mediainfo", "--Details=1", path)
    fields = {}
    for field in ("bit_rate_mode", "bit_rate", "bit_rate_precision", "wait_frames"):
        match = re.search(rf"\b{field}:\s+(\d+) ", trace)
        if match:
            fields[field] = int(match[1])
    return dict(audio_mode=audio.get("BitRate_Mode"), audio_bps=audio.get("BitRate"),
                audio_text=audio.get("BitRate_String"),
                precision_in_full_json=any("precision" in k.lower() for k in audio if "rate" in k.lower()),
                trace=fields)


def inspect_rate(path):
    properties = output("gpac", "-i", path, "inspect:full")
    return int(re.search(r"^\s*Bitrate: (\d+)\s*$", properties, re.M)[1])


def mp4box(path):
    info = output("MP4Box", "-info", "1", path)
    stats = re.search(r"Total size (\d+) bytes - Total samples duration (\d+) ms", info)
    rates = re.search(r"Average rate ([.\d]+) kbps - Max Rate ([.\d]+) kbps", info)
    xml = ElementTree.fromstring(output("MP4Box", "-std", "-diso", path))
    dac4, = (node for node in xml.iter() if node.get("Type") == "dac4")
    return dict(total_bytes=int(stats[1]), duration_ms=int(stats[2]), average_kbps=float(rates[1]),
                max_kbps=float(rates[2]), dac4_rate_attributes={k: v for k, v in dac4.attrib.items()
                                                              if "bitrate" in k.lower().replace("_", "")})


def ffprobe(path):
    data = json.loads(output("ffprobe", "-v", "error", "-show_entries", "stream=bit_rate:format=bit_rate",
                             "-of", "json", path))
    stream, = data["streams"]
    return dict(stream_bps=stream.get("bit_rate"), format_bps=data["format"].get("bit_rate"))


def read_track(path):
    return dict(mediainfo=mediainfo(path), gpac_pid_bps=inspect_rate(path),
                mp4box=mp4box(path), ffprobe=ffprobe(path))


def read(work):
    registered = json.loads((BASE / "structure.json").read_text())
    rows = []
    for kbps in (128, 256, 768, 1500):
        rate = 1000 * kbps
        mp4 = work / "mac" / f"noise5-simple-{kbps}" / "noise5.mp4"
        sync = mp4.with_suffix(".ac4")
        data, stream = mp4.read_bytes(), sync.read_bytes()
        row, = (r for r in registered if (r["scene"], r["mode"], r["target_bps"]) == ("noise5", "simple", rate))
        assert (sha(data), sha(stream)) == (row["mp4_sha256"], row["ac41_sha256"])
        frames = FILL.raw_packets(stream)
        assert frames == demux(mp4, data)
        size = sum(map(len, frames))
        payload_rate = 8 * size * 48000 / (len(frames) * 2048)
        config, _ = sample_table(data, len(frames))
        precision = check_dsi(config, rate, 5)
        track = read_track(mp4)
        fields = track["mediainfo"]["trace"]
        assert (fields["bit_rate_mode"], fields["bit_rate"], fields["bit_rate_precision"]) == (1, rate, precision)
        stats = track["mp4box"]
        assert (stats["total_bytes"], stats["duration_ms"]) == (size, (len(frames) - 1) * 2048 * 1000 // 48000)
        assert abs(8 * size / stats["duration_ms"] - stats["average_kbps"]) < 0.0051
        raw = dict(mediainfo=mediainfo(sync), gpac_pid_bps=inspect_rate(sync), ffprobe=ffprobe(sync))
        assert raw["mediainfo"]["trace"] == {"wait_frames": 0}
        rows.append(dict(target_bps=rate, precision_bps=precision, frames=len(frames),
                         raw_bytes=size, raw_average_bps=round(payload_rate, 6), mp4=track, ac41=raw))

        if kbps == 256:
            # E.7.1。保留第 0–26 位和第 91 位之后的 DSI，只改两个 32 位字段。
            bits = "".join(f"{byte:08b}" for byte in config)
            changed = bits[:27] + f"{300000:032b}{50000:032b}" + bits[91:]
            edited = int(changed, 2).to_bytes(len(config), "big")
            box = b"dac4" + config
            assert data.count(box) == 1
            with TemporaryDirectory() as tmp:
                control = Path(tmp) / "control.mp4"
                control.write_bytes(data.replace(box, b"dac4" + edited))
                assert demux(control, control.read_bytes()) == frames
                control_readers = read_track(control)
                trace = control_readers["mediainfo"]["trace"]
                assert (trace["bit_rate"], trace["bit_rate_precision"]) == (300000, 50000)
                assert abs(payload_rate - trace["bit_rate"]) <= trace["bit_rate_precision"]
    return dict(versions=dict(mediainfo=output("mediainfo", "--Version").strip().splitlines()[-1],
                              gpac=output("MP4Box", "-version").splitlines()[0],
                              ffprobe=output("ffprobe", "-version").splitlines()[0]),
                tracks=rows, changed_dsi_same_samples=control_readers)


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("acceptance_work", type=Path)
    p.add_argument("out_json", type=Path)
    args = p.parse_args()
    save(args.out_json, read(args.acceptance_work.resolve()))
