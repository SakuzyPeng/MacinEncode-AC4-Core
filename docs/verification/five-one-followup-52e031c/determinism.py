"""相同的六声道 WAV 分别送入本机与 Linux amd64 编码器，核对两种封装和预检拒绝。"""

import argparse
import json
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory

from probe import CAPS, inputs, lfe_only, save, sha, write_pcm


def compare(examples, linux_encoder, image, quality, work):
    sources = work / "wavs"
    sources.mkdir()
    for name, x, _ in inputs(examples, work):
        wav = sources / (name + ".wav")
        write_pcm(wav, lfe_only(x))
        assert sha(wav.read_bytes()) == quality[name]["wav_sha256"]
    for platform in ("native", "linux"):
        for cap in CAPS:
            (work / platform / str(cap)).mkdir(parents=True)
    # 一次启动运行全部用例。只有输出目录可写。
    script = """
set -eu
uname -sm
for wav in /inputs/*.wav; do
    name=${wav##*/}
    for cap in 136 160; do
        log=/out/$cap/${name%.wav}
        status=0
        /encoder "$wav" "/out/$cap" "$cap" > /dev/null 2> "$log.stderr" || status=$?
        echo "$status" > "$log.status"
    done
done
"""
    system = subprocess.check_output([
        "docker", "run", "--rm", "--pull=never", "--platform", "linux/amd64",
        "--network=none", "--read-only", "-v", f"{linux_encoder}:/encoder:ro",
        "-v", f"{sources}:/inputs:ro", "-v", f"{work / 'linux'}:/out",
        image, "sh", "-c", script], text=True, timeout=300).strip()
    assert system == "Linux x86_64"
    positive, negative = [], []
    for name, case in quality.items():
        for cap in CAPS:
            mac, linux = (work / platform / str(cap) for platform in ("native", "linux"))
            result = subprocess.run([examples / "five_one_encode", sources / (name + ".wav"), mac, str(cap)],
                                    capture_output=True, text=True, timeout=60)
            assert result.returncode == int((linux / (name + ".status")).read_text())
            record = case["caps"][str(cap)]
            if "rejected_frame" in record:
                assert result.returncode and result.stderr == (linux / (name + ".stderr")).read_text()
                assert f"the LFE input of frame {record['rejected_frame']} has" in result.stderr
                assert not any((d / (name + ext)).exists() for d in (mac, linux) for ext in (".ac4", ".mp4"))
                negative.append([name, cap])
            else:
                assert result.returncode == 0
                for ext in ("ac4", "mp4"):
                    filename = f"{name}.{ext}"
                    data = (mac / filename).read_bytes()
                    assert data == (linux / filename).read_bytes()
                    assert sha(data) == record[ext + "_sha256"]
                positive.append([name, cap])
    return dict(linux_system=system, container_image=image,
                native_encoder_sha256=sha((examples / "five_one_encode").read_bytes()),
                linux_encoder_sha256=sha(linux_encoder.read_bytes()),
                identical_ac41_and_mp4=positive, identical_rejections=negative)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for arg in ("examples", "linux_encoder", "quality_json", "out_json"):
        parser.add_argument(arg, type=Path)
    parser.add_argument("--image", default="sha256:160466e67bb85a4099d9d9c2356b4a6a64747b281a22c142efbd4539db1b8525")
    args = parser.parse_args()
    with TemporaryDirectory(dir=args.out_json.resolve().parent) as tmp:
        rows = compare(args.examples.resolve(), args.linux_encoder.resolve(), args.image,
                       json.loads(args.quality_json.read_text()), Path(tmp))
    save(args.out_json, rows)
