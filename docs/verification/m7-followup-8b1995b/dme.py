"""核对既有 DME 母版与码流的来源，逐流统计真正传送带数的对象帧。"""

import argparse
from collections import defaultdict
from hashlib import sha256
import json
from pathlib import Path
import subprocess


def read(path):
    return json.loads(path.read_bytes())


def digest(path):
    return sha256(path.read_bytes()).hexdigest()


def provenance(folder):
    source = read(folder / "provenance.json")
    for job in source["encode"]["jobs"]:
        if job["backend"] == "dme_ac4":
            assert job["iframe_interval"] == "1sec"
            path = folder / job["output"]
            yield job, path, source["artifacts"][job["output"]]["sha256"]


def sources(repo):
    experiments = repo / "docs/experiments"
    reserve = read(experiments / "dme_reserve_20261108.json")
    for case in reserve["cases"]:
        for row in case["outputs"]:
            job = row["job"]
            if job["backend"] == "dme_ac4":
                yield case["case_id"], job, repo / row["file"], row["sha256"], row["ajoc"]

    axes = repo / "vectors/probe_axes_single_object"
    for job, path, expected in provenance(axes):
        yield axes.name, job, path, expected, None

    archive = repo / "tmp/drp_pcm_crosscheck"
    for study, subfolder in [("aspx_phase", "noise_investigation"), ("aspx_remaining", "remaining_aspx")]:
        recipes = read(experiments / f"{study}_investigation.json")["synthetic_recipes"]
        for recipe in recipes.values():
            case = recipe["case"]
            folder = archive / subfolder / case["case_id"]
            assert digest(folder / "case.json") == recipe["case_sha256"]
            if "provenance_sha256" in recipe:
                assert digest(folder / "provenance.json") == recipe["provenance_sha256"]
                for job, path, expected in provenance(folder):
                    yield folder.name, job, path, expected, None
            else:
                assert digest(folder / "normalized/output.wav") == recipe["normalized_adm_sha256"]
                config, = case["dme_ac4"]
                job = dict(level=config["level"], bitrate_kbps=config["bitrate"], encoder_mode=config["mode"])
                path = folder / "encoded" / f"master_ac4_dme_l{job['level']}_{job['bitrate_kbps']}K.m4a"
                yield folder.name, job, path, recipe["encoded_mp4_sha256"], None


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for arg in ("sources", "inspector", "output"):
        parser.add_argument(arg, type=Path)
    args = parser.parse_args()
    inspector_sha256 = digest(args.inspector)
    rows = []
    reference = defaultdict(set)
    for case, job, path, expected, previous in sources(args.sources):
        assert digest(path) == expected
        trace = json.loads(subprocess.check_output([args.inspector, "trace", path]))["result"]
        ajoc = trace["validation"]["ajoc"]
        frames = trace["frames"]["count"]
        coverage = ajoc["coverage"]
        assert frames == coverage["frames"] == coverage["parsed"] and not coverage["failures"]
        objects = ajoc["observations"]["ajoc_matrix"]["objects"]
        hist = {band: n for band, n in objects["parameter_bands"].items() if n}
        assert sum(hist.values()) == objects["with_parameters"] > 0
        tier = job["level"], job["bitrate_kbps"]
        if previous is not None:
            assert coverage["parsed"] == previous["coverage"]["parsed"]
            assert objects == previous["observations"]["ajoc_matrix"]["objects"]
            reference[tier].update(hist)
        rows.append(dict(group="reserve" if previous is not None else "additional",
                         case=case, level=tier[0], kbps=tier[1], mode=job["encoder_mode"],
                         file=path.name, sha256=expected, frames=frames, absent=objects["absent"],
                         present=objects["present"], with_parameters=objects["with_parameters"], bands=hist))
    assert len(rows) == 21 and len({row["sha256"] for row in rows}) == len(rows)
    for row in rows:
        row["matches_reserve"] = set(row["bands"]) == reference[row["level"], row["kbps"]]
    assert digest(args.inspector) == inspector_sha256
    args.output.write_text(json.dumps(dict(inspector_sha256=inspector_sha256, tracks=rows),
                                      indent=2, ensure_ascii=False) + "\n")


if __name__ == "__main__":
    main()
