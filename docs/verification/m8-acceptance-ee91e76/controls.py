"""在相同五点有声核心中替换本仓库独立原型的参数。分别核对码值、连续解码和每个入口的对象 PCM。"""

import argparse
from concurrent.futures import ThreadPoolExecutor
import json
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory
import traceback
from types import SimpleNamespace

from streams import ROOT, save, sha
from readback import FILL, FIXES, media, mux, paired, mapping, read_stream
from verify import pcm_checks

GROUPS = {"coarse": "coarse", "points": "two-point", "wet": "wet", "reduced": "reduced"}


def compare(raw, control, entries, c, args, tmp, cold=True):
    a, b = (mux(r, args.pack, c, tmp, name) for name, r in [("actual", raw), ("absolute", control)])
    assert FIXES.packets(a) == (raw, entries) and FIXES.packets(b) == (control, entries)
    pcm = pcm_checks(a, b, tmp, len(raw), c.samples)
    FILL.FORGE = args.forge
    af = FIXES.forge_pcm(raw, tmp, c.objects)
    bf = FIXES.forge_pcm(control, tmp, c.objects)
    assert af == bf and any(af[0]), (c, "ICLForge PCM")
    if cold:
        payload = paired(raw, control, entries)
        for mode, n in [("core", 5), ("full", c.objects)]:
            run = subprocess.run([args.cold, mode, str(n)], input=payload, capture_output=True)
            assert run.returncode == 0 and run.stdout.decode().split() == [
                str(len(raw)),
                str(len(entries)),
            ], run.stderr
    return dict(drp=pcm, forge=sha(af[0]), frames=len(raw), entries=entries)


def form(base, seq):
    return [f.with_parameters(f.dmx, seq[min(k, len(seq) - 1)], f.umx) for k, f in enumerate(base)]


def check_actual(v, p, group):
    assert p.present == tuple(not x for x in v["absent"])
    assert p.decor == v.get("decorrelators", 0) and p.starts == ((0, v["start"]) if v.get("second") else (0,))
    for o, obj in enumerate(p.rows):
        nb = p.bands[o]
        if p.present[o]:
            assert nb == v.get("object_bands", [v["bands"]] * len(p.rows))[o]
            assert p.coarse[o] == (group == "coarse" or v.get("quant") == "COARSE")
        for point, rows in enumerate(obj):
            ref = [*(v["second"] if point else v["rows"])[o]]
            if "wet" in v:
                ref.extend(v["wet"][point][o])
            for row, expect in zip(rows, ref, strict=True):
                assert bytes(row[b] for b in mapping()[nb]) == bytes(expect[b] for b in mapping()[v["bands"]])


def main():
    p = argparse.ArgumentParser(description=__doc__)
    for arg in ["work", "seek", "forge", "cold", "pack"]:
        p.add_argument(arg, type=lambda s: Path(s).resolve())
    p.add_argument("--jobs", type=int, default=4)
    a = p.parse_args()
    out = a.work / "controls"
    out.mkdir(exist_ok=True)
    cmd = ["python3", ROOT / "tools/check_ajoc_huffman.py"]
    for key, flag in GROUPS.items():
        cmd.extend([f"--{flag}-vectors", a.work / f"{key}.json"])
    subprocess.run(cmd, check=True, stdout=subprocess.DEVNULL)
    jobs = [
        (g, v, m)
        for g in GROUPS
        for v in json.loads((a.work / f"{g}.json").read_text())
        for m in ("simple", "aspx")
    ]
    bases = {}
    for count, m in sorted({(len(v["rows"]), m) for _, v, m in jobs}):
        root = a.work / f"control-base-{count}-{m}"
        root.mkdir(exist_ok=True)
        scene = root / "source.txt"
        # 每个核心声道都有标记；少于五个对象时各对象放在不同锚点。
        anchors = [("-1 1", 0), ("1 1", 1), ("0 1", 2), ("-1 0", 3), ("1 0", 4)]
        scene.write_text(
            "".join(
                f"object {a.work / 'inputs/anchors' / f'anchor-{i}.wav'}\nposition {xy} 0\n"
                for xy, i in (anchors[o % 5] for o in range(count))
            )
        )
        for platform, exe in [("mac", "m3-mac"), ("linux", "linux-encoder")]:
            dest = root / platform
            dest.mkdir(exist_ok=True)
            if not (dest / "source.ac4").exists():
                subprocess.run(
                    [
                        a.work / exe,
                        "--dynamic-core" if m == "simple" else "--aspx",
                        "--iframe-interval",
                        "6",
                        scene,
                        dest,
                    ],
                    check=True,
                    capture_output=True,
                )
        files = media(root / "mac")
        assert all(f.read_bytes() == media(root / "linux")[ext].read_bytes() for ext, f in files.items())
        raw, entries = FIXES.packets(files)
        c = SimpleNamespace(
            objects=count,
            mode=m,
            lfe=False,
            bands=23,
            level=0,
            rate=0,
            options="",
            linked=False,
            samples=48000,
            key=f"{m}-{count}",
        )
        bases[count, m] = (read_stream(raw, entries, c, a.seek), entries, c)

    def run(job):
        g, v, m = job
        name = v["name"] + "-" + m
        dest = out / (name + ".json")
        at = 2 if v["time"] else 6
        if dest.is_file():
            saved = json.loads(dest.read_text())
            if not saved.get("failure") and (saved.get("target", 2) == at):
                return
        base, entries, case = bases[len(v["rows"]), m]
        c = SimpleNamespace(
            **{
                **vars(case),
                "bands": v["bands"],
                "options": "q" if g == "coarse" or v.get("quant") == "COARSE" else "",
            }
        )
        row = dict(name=name, target=at)
        assert (at in entries) != v["time"]
        try:
            with TemporaryDirectory(dir=a.work) as wd:
                tmp = Path(wd)
                coded = form(
                    base, [v["prime_absolute"]] * (at - 1) + [v["prime"], v["current"], v["absolute"]]
                )
                if g == "coarse":
                    ref = form(
                        base,
                        [v["fine_prime_absolute"]] * (at - 1)
                        + [v["fine_prime"], v["fine_current"], v["fine_absolute"]],
                    )
                else:
                    ref = form(base, [v["prime_absolute"]] * at + [v["absolute"]])
                frames = read_stream(coded, entries, c, a.seek)
                check_actual(v, frames[at].dry, g)
                reference = read_stream(
                    ref,
                    entries,
                    SimpleNamespace(**{**vars(c), "options": ""}) if g == "coarse" else c,
                    a.seek,
                )
                if g == "coarse":
                    for f, r in zip(frames, reference, strict=True):
                        for actual, wanted in zip(f.dry.rows, r.dry.rows, strict=True):
                            assert tuple(bytes(2 * q for q in lane) for lane in actual[0]) == wanted[0]
                row.update(compare(coded, ref, entries, c, a, tmp))
                if v.get("iframe_time"):
                    # 将替代位串放在真正的 I 帧，另起对照；不能在依赖帧冒充 I 帧测试。
                    variants = []
                    for key in ("current", "iframe_time"):
                        frames = form(base, [v[key], v["absolute"]])
                        folder = tmp / key
                        folder.mkdir()
                        files = mux(frames, a.pack, c, folder, "variant")
                        outputs = {}
                        for mode in ("core", "objects"):
                            try:
                                outputs[mode] = sha(FIXES.drp_pcm(files[".ac4"], folder, mode).tobytes())
                            except (RuntimeError, AssertionError) as e:
                                outputs[mode] = f"refused: {e}"
                        try:
                            outputs["forge"] = sha(FIXES.forge_pcm(frames, folder, c.objects)[0])
                        except (RuntimeError, AssertionError) as e:
                            outputs["forge"] = f"refused: {e}"
                        variants.append(outputs)
                    row["iframe_time"] = dict(zip(("frequency", "alternative"), variants))
        except Exception:
            row["failure"] = traceback.format_exc()
        save(dest, row)
        print(name, row.get("failure", "ok"), flush=True)

    with ThreadPoolExecutor(a.jobs) as pool:
        list(pool.map(run, jobs))

    grouped, digests = {}, {}
    for group in GROUPS:
        vectors = json.loads((a.work / f"{group}.json").read_text())
        grouped[group] = {}
        for vec in vectors:
            target = 2 if vec["time"] else 6
            modes = {}
            for mode in ("simple", "aspx"):
                record = json.loads((out / f"{vec['name']}-{mode}.json").read_text())
                assert "failure" not in record and record.get("target", 2) == target, record
                record["target"] = target
                if "iframe_time" in record:
                    record["alternative_changes_bits"] = vec["iframe_time"] != vec["current"]
                modes[mode] = record
            grouped[group][vec["name"]] = modes
        digests[group] = sha("".join(f"{v['name']}:{v['current']}\n" for v in vectors).encode())
    save(a.work / "controls.json", dict(vector_hashes=digests, groups=grouped))


if __name__ == "__main__":
    main()
