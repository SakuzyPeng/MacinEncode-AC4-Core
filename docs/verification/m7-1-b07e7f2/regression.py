"""对合并版本的缺省调用复跑 M3–M6 的 A-JOC 固定量化和 CBR 哈希。"""

import argparse
import json
from pathlib import Path
import subprocess
import sys

import numpy as np
import soundfile as sf
from tempfile import TemporaryDirectory

from cases import ROOT, VERIFY, load_module, save, sha
from replay import cases as m6_cases, boundary


def hashes(path):
    return {ext: sha(path.with_suffix(ext).read_bytes()) for ext in (".ac4", ".mp4")}


def check(encoder, arguments, scene, out, ceiling, expected):
    subprocess.run([encoder, *arguments, scene, out, str(ceiling)], check=True, capture_output=True)
    result = hashes(out / scene.name)
    assert result == expected, (scene, arguments, result, expected)
    return result


def verify(encoder, driver, m6, static, forge, tmp):
    def registered(name):
        return json.loads((VERIFY / name).read_text())

    levels = registered("m3-levels-56aff5b.json")
    fixed = levels["drp"]
    recovery = registered("m3-dry-recovery-6abf4fc.json")
    cases = [(static / (name + ".txt"), 160, data["sha256"]) for name, data in fixed.items()]
    for name, data in recovery["cases"].items():
        for mode in ("solo", "pair"):
            cases.append(
                (static / f"{name}-{mode}.txt", data["scale_factor_ceiling"], data[mode + "_sha256"])
            )
    for name, data in recovery["historical_controls"]["iclforge_separate_markers"].items():
        count = name.removeprefix("markers")
        time = np.arange(48000) / 48000
        scene = tmp / (name + ".txt")
        objects = []
        for i, frequency in enumerate(levels["iclforge_separate_markers"][count]["frequencies_hz"]):
            wav = f"{name}-{i}.wav"
            sf.write(tmp / wav, np.rint(768 * np.sin(2 * np.pi * frequency * time)).astype("<i2"), 48000)
            objects.append(f"object {wav}\nposition 0 1 0\ngain 0\n")
        scene.write_text("".join(objects))
        cases.append((scene, 160, data["sha256"]))
    baseline = registered("m4-1-b599520.json")["cases"]
    cases.append((m6 / "scenes/event15.txt", 160, baseline["event15"]["static_sha256"]))
    static_hashes = {}
    for scene, ceiling, expected in cases:
        with TemporaryDirectory(dir=tmp) as td:
            static_hashes[scene.stem] = check(encoder, [], scene, Path(td), ceiling, expected)
    for name, data in baseline.items():
        for mode, flags in (("static", []), ("dynamic", ["--dynamic-core"])):
            with TemporaryDirectory(dir=tmp) as td:
                check(encoder, flags, m6 / "scenes" / (name + ".txt"), Path(td), 160, data[mode + "_sha256"])
    a = registered("m4-2-c7d5331.json")["measurements"]
    probe = subprocess.check_output(
        [sys.executable, ROOT / "tools/check_m4_aspx.py", "--encoder", encoder, "--forge", forge]
    )
    aspx = json.loads(probe)
    assert aspx == a
    m5 = load_module("fixed_m5", VERIFY / "m5-acceptance-66e08f5/replay.py")
    base = m5.check_inputs(m6 / "scenes")
    m5out = tmp / "m5"
    m5.encode(encoder, m6 / "scenes", m5out)
    for row in base["outputs"]:
        dest = m5out / f"{row['mode']}-{row['ceiling']}" / (row["scene"] + ".ac4")
        assert hashes(dest) == {".ac4": row["ac41_sha256"], ".mp4": row["mp4_sha256"]}
    history = registered("m5-quality-trim-ccc6717/audio.json")["details"]
    rejections = {
        f"{r['case']}/{r['codec']}/{r['scale_factor_ceiling']}": r["stderr"]
        for r in history
        if r["expected_rejection"]
    }
    assert json.loads((m5out / "rejections.json").read_text()) == rejections
    fixed_noise = load_module("fixed_noise", VERIFY / "m6-rate-probe-1cd980e/probe.py")
    fixed_expected = registered("m6-rate-probe-1cd980e/results.json")["fixed_quantization"]["rows"]
    captured = subprocess.check_output(
        [sys.executable, Path(fixed_noise.__file__), "encode", encoder, m6 / "noise", tmp / "old-noise"]
    )
    assert json.loads(captured) == fixed_expected
    table = registered("m6-acceptance-863bd0f/structure.json")
    controls = registered("m6-acceptance-863bd0f/controls.json")
    expected = {
        (r["scene"], r["mode"], r["target_bps"]): {".ac4": r["ac41_sha256"], ".mp4": r["mp4_sha256"]}
        for r in table
    }
    for c in m6_cases():
        with TemporaryDirectory(dir=tmp) as td:
            check(
                encoder,
                [{"simple": "--dynamic-core", "aspx": "--aspx"}[c.mode], "--cbr", str(c.rate_bps // 1000)],
                c.scene_path(m6),
                Path(td),
                c.ceiling,
                expected[c.scene, c.mode, c.rate_bps],
            )
    low = controls["fixed_noise5_lfe"]
    with TemporaryDirectory(dir=tmp) as td:
        check(
            encoder,
            ["--aspx"],
            m6 / "noise/noise5-lfe.txt",
            Path(td),
            160,
            {"." + k: v for k, v in low.items()},
        )
    (tmp / "bounds").symlink_to(m6 / "bounds", target_is_directory=True)
    boundary(driver, tmp, "mac")
    assert hashes(tmp / "prefix/crop.ac4") == expected["crop", "simple", 113250]
    return dict(
        static=static_hashes,
        m4_1_pairs=2 * len(baseline),
        m4_2_levels=list(aspx["levels"]),
        m5_streams=len(base["outputs"]),
        m5_rejections=len(base["rejections"]),
        fixed_noise=len(fixed_expected),
        m6_complete=len(table) - 1,
        m6_crop=expected["crop", "simple", 113250],
        m6_fixed_lfe=low,
        small_budget=(tmp / "negative-mac.txt").read_text().strip(),
    )


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    for name in ("work", "encoder", "record", "m6", "static", "forge"):
        p.add_argument(name, type=Path)
    a = p.parse_args()
    with TemporaryDirectory(dir=a.work) as td:
        result = verify(
            *(getattr(a, k).resolve() for k in ("encoder", "record", "m6", "static", "forge")), Path(td)
        )
    save(a.work / "regression.json", result)
    print("历史回归通过")
