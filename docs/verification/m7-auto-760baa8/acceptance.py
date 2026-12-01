"""ADR-0012 自动选带实解验收。两平台各运行 encode，比较机运行 verify。"""

import argparse
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass
import json
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory

import numpy as np

HERE = Path(__file__).resolve().parent
EXPLICIT = HERE.parent / "m7-1-b07e7f2"
sys.path.insert(0, str(EXPLICIT))
from cases import Case, MODES, cases, load_module, save, sha
from access import PROBE, verify as verify_structure
from quality import FILL, score


@dataclass(frozen=True)
class Trial(Case):
    ceiling: int = 160

    @property
    def key(self):
        return super().key if self.ceiling == 160 else f"{super().key}-sf{self.ceiling}"


def matrix():
    # 每个历史 CBR 输入及设置只跑一次。期望值取自 ADR-0012 的两个登记档位。
    result = {}

    def add(scene, mode, lfe, rate, sparse=False, absent=False, ceiling=160):
        bands = 7 if rate == 128 and not lfe and ceiling == 160 and not (sparse or absent) else 23
        c = Trial(scene, mode, lfe, rate, bands, sparse, absent, ceiling)
        result[c.key] = c

    for c in cases():
        if c.rate:
            add(c.scene, c.mode, c.lfe, c.rate, c.sparse, c.absent)
    for mode in MODES:
        for rate in (127, 129):
            add("shared", mode, False, rate)
        for ceiling in (136, 159, 161):
            add("shared", mode, False, 128, ceiling=ceiling)
        add("transition", mode, False, 128, sparse=True)
        add("transition", mode, False, 128, absent=True)
        add("event15", mode, False, 128)
    return list(result.values())


def check_inputs(inputs):
    manifest = json.loads((EXPLICIT / "input-hashes.json").read_text())
    for name, expected in manifest.items():
        data = (inputs / name).read_bytes()
        if sha(data) == expected:
            continue
        # libsndfile 写浮点 WAV 时在 PEAK 块记录生成时间。只复原登记批次的这四字节，再核对整个文件。
        assert data[:4] == b"RIFF" and data[8:12] == b"WAVE", name
        pos = 12
        while pos + 8 <= len(data):
            size = int.from_bytes(data[pos + 4 : pos + 8], "little")
            if data[pos : pos + 4] == b"PEAK" and size >= 8:
                data = data[: pos + 12] + (1796089375).to_bytes(4, "little") + data[pos + 16 :]
                break
            pos += 8 + size + size % 2
        assert sha(data) == expected, name


def encode_one(encoder, inputs, dest, c, bands):
    scene = inputs / c.scene / ("with-low.txt" if c.lfe else "scene.txt")
    flags = [MODES[c.mode], "--cbr", str(c.rate), "--bands", bands]
    if c.sparse:
        flags.append("--sparse")
    if c.absent:
        flags.append("--absent")
    run = subprocess.run([encoder, *flags, scene, dest, str(c.ceiling)], capture_output=True, text=True)
    if run.returncode:
        raise RuntimeError(f"{c.key}: {run.stderr.strip()}")
    return scene.stem, run.stdout


def rejections(encoder, inputs, out):
    scene = inputs / "shared/scene.txt"
    low = inputs / "event15/with-low.txt"
    tests = [
        ("static", ["--cbr", "128"], scene, "only supported with the dynamic five-point core"),
        ("fixed-simple", ["--dynamic-core"], scene, "only supported with a constant bit rate"),
        ("fixed-aspx", ["--aspx"], scene, "only supported with a constant bit rate"),
    ]
    for mode, required in (("simple", 865), ("aspx", 884)):
        error = f"frame 2 needs at least {required} bytes at every scale factor offset, more than its 683-byte"
        tests.append((f"event15-{mode}-lfe", [MODES[mode], "--cbr", "128"], low, error))
    errors = {}
    for key, flags, source, expected in tests:
        with TemporaryDirectory(dir=out) as tmp:
            run = subprocess.run([encoder, *flags, "--bands", "auto", source, tmp, "160"], capture_output=True, text=True)
            assert run.returncode == 1 and expected in run.stderr and not list(Path(tmp).iterdir()), (key, run.stderr)
            errors[key] = run.stderr.strip()
    return errors


def encode(args):
    inputs = args.inputs.resolve()
    encoder = args.encoder.resolve()
    out = args.out.resolve()
    check_inputs(inputs)
    out.mkdir(parents=True)

    def run(c):
        dest = out / c.key
        dest.mkdir()
        _, summary = encode_one(encoder, inputs, dest, c, "auto")
        status = "no accepted tier" if c.bands == 23 else "accepted tier"
        assert f"dry parameter bands {c.bands} (automatic, {status})" in summary, (c.key, summary)
        (dest / "encoder.log").write_text(summary)

    with ThreadPoolExecutor(args.jobs) as pool:
        list(pool.map(run, matrix()))
    errors = rejections(encoder, inputs, out)
    save(out / "rejections.json", errors)
    print(f"{len(matrix())} 条码流，{len(errors)} 条拒绝路径")


def verify(args):
    work = args.work.resolve()
    seek, cold, forge, baseline = (path.resolve() for path in (args.seek, args.cold, args.forge, args.baseline))
    FILL.FORGE = forge
    check_inputs(work / "inputs")
    registry = json.loads((EXPLICIT / "structure.json").read_text())["tracks"]
    quality = json.loads((EXPLICIT / "quality.json").read_text())["tracks"]
    errors = json.loads((work / "mac/rejections.json").read_text())
    assert errors == json.loads((work / "linux/rejections.json").read_text())

    def run(c):
        with TemporaryDirectory(dir=work) as tmp:
            tmp = Path(tmp)
            stem, _ = encode_one(baseline, work / "inputs", tmp, c, str(c.bands))
            for ext in (".ac4", ".mp4"):
                name = stem + ext
                assert (tmp / name).read_bytes() == (work / "mac" / c.key / name).read_bytes(), (c.key, ext)
            structure = verify_structure(work, c, seek, cold)
            audio = score(c, work, tmp)
        expected_bytes = (structure["dry_bits_total"] + 7) // 8
        assert f"({expected_bytes} bytes of dry codewords)" in (work / "linux" / c.key / "encoder.log").read_text()
        if c.key in registry:
            assert structure == registry[c.key], c.key
            previous = quality[c.key]
            assert audio["pcm_sha256"] == previous["pcm_sha256"], c.key
            assert audio["object_third_octave_db"] == previous["object_third_octave_db"], c.key
            np.testing.assert_allclose(audio["object_snr_db"], previous["object_snr_db"], rtol=0, atol=1e-8)
            assert audio["core_snr_db"].keys() == previous["core_snr_db"].keys(), c.key
            for speaker, value in audio["core_snr_db"].items():
                np.testing.assert_allclose(value, previous["core_snr_db"][speaker], rtol=0, atol=1e-8)
        row = dict(
            bands=c.bands,
            frames=structure["frames"],
            entries=structure["entries"],
            hashes=structure["hashes"],
            dry_indices_sha256=structure["dry_indices_sha256"],
            dry_bits_total=structure["dry_bits_total"],
            mean_bytes=structure["mean_bytes"],
            pcm_sha256=audio["pcm_sha256"],
            mean_db=audio["mean_db"],
            minimum_db=audio["minimum_db"],
        )
        if c.key not in registry:
            for field in ("core_snr_db", "object_snr_db", "object_third_octave_db"):
                row[field] = audio[field]
        return c.key, row

    trials = matrix()
    with ThreadPoolExecutor(args.jobs) as pool:
        rows = dict(pool.map(run, trials))
    gates = {}
    for c in trials:
        if c.bands == 7 and c.scene in ("noise15", "shared", "event5"):
            full = quality[Case(c.scene, c.mode, False, 128, 23).key]
            actual = rows[c.key]
            assert actual["mean_db"] > full["mean_db"] and actual["minimum_db"] >= full["minimum_db"], c.key
            gates[c.key] = [full["mean_db"], full["minimum_db"]]
    assert len(gates) == 6

    # 256 kbps 的自动回退流含历史负对照所需的五个 23 带锚点。
    source = Case("noise5", "simple", False, 256, 23).key
    packets = FILL.raw_packets((work / "mac" / source / "scene.ac4").read_bytes())
    ctl = load_module("auto_decoder_checks", PROBE / "decoder_checks.py")
    with TemporaryDirectory(dir=work) as tmp:
        negative = ctl.check_access(packets, rows[source]["pcm_sha256"]["icl_objects"], seek, Path(tmp), source=source)
    result = dict(
        streams=rows,
        historical_streams=sum(c.key in registry for c in trials),
        frames=sum(r["frames"] for r in rows.values()),
        entries=sum(r["entries"] for r in rows.values()),
        gate_baselines_mean_min_db=gates,
        false_entry=negative,
        rejections=errors,
    )
    save(work / "results.json", result)
    print(f'{len(rows)} 条码流，{result["frames"]} 帧，{result["entries"]} 个入口')


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    for name, arguments, function in (
        ("encode", ("encoder", "inputs", "out"), encode),
        ("verify", ("work", "baseline", "seek", "cold", "forge"), verify),
    ):
        cmd = commands.add_parser(name)
        for arg in arguments:
            cmd.add_argument(arg, type=Path)
        cmd.add_argument("--jobs", type=int, default=3)
        cmd.set_defaults(run=function)
    args = parser.parse_args()
    args.run(args)
