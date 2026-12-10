"""用当前 release 库复跑七份历史计量器并补上 ICLForge 核心边界。旧 API 仅补缺省字段。"""

import argparse
import csv
from pathlib import Path
import subprocess
from streams import ROOT, save, sha


def export(out, report):
    with (out / "core-bytes.csv").open("w", newline="") as dst:
        writer = csv.writer(dst, lineterminator="\n")
        writer.writerow(["stage", "data_row", "mean_core_bytes"])
        for stage in range(1, 8):
            record = report[str(stage)] if str(stage) in report else report[stage]
            with (out / f"m8-{stage}.csv").open() as src:
                measured = [
                    (i, row["core_bytes"])
                    for i, row in enumerate(csv.DictReader(src), 1)
                    if row["core_bytes"]
                ]
            assert len(measured) == record["core_readbacks"]
            writer.writerows((stage, i, value) for i, value in measured)
    if any(record["differences"] for record in report.values()):
        raise SystemExit("历史列有差异，见 comparison.json")


def main():
    p = argparse.ArgumentParser(description=__doc__)
    for name in ("work", "target", "inputs", "seek"):
        p.add_argument(name, type=lambda s: Path(s).resolve())
    a = p.parse_args()
    out = a.work / "bytes"
    out.mkdir(exist_ok=True)
    report = {}
    for stage in (1, 2, 3, 4, 5, 6, 7):
        (folder,) = (ROOT / "docs/verification").glob(f"m8-{stage}-bytes-*")
        source = (folder / "measure.rs").read_text()
        if stage <= 6:
            marker = "downmix: AjocDownmix::Dynamic,"
            assert source.count(marker) == 1
            source = source.replace(
                marker,
                marker
                + "\n        allocation: Default::default(),"
                + ("\n        md_compat: Default::default()," if stage < 6 else ""),
            )
        rs = out / f"m8_{stage}.rs"
        rs.write_text(source)
        exe = out / f"m8_{stage}"
        subprocess.run(
            [
                "rustc",
                "--edition",
                "2024",
                "-O",
                rs,
                "--extern",
                f"macinencode_ac4_core={a.target}/release/libmacinencode_ac4_core.rlib",
                "-L",
                f"dependency={a.target}/release/deps",
                "-o",
                exe,
            ],
            check=True,
        )
        results = out / f"m8-{stage}.csv"
        if not results.exists():
            partial = results.with_suffix(".tmp")
            with partial.open("wb") as stdout:
                subprocess.run([exe, a.inputs, a.seek], stdout=stdout, check=True)
            partial.replace(results)
        rows = list(csv.DictReader(results.open()))
        ref = list(csv.DictReader((folder / "results.csv").open()))
        diffs = []
        for i, (r, old) in enumerate(zip(rows, ref, strict=True)):
            for col in old:
                if col != "core_bytes" and r[col] != old[col]:
                    diffs.append([i + 1, col, old[col], r[col]])
        report[stage] = dict(
            rows=len(rows),
            core_readbacks=sum(bool(x["core_bytes"]) for x in rows),
            sha256=sha(results.read_bytes()),
            differences=diffs,
        )
        save(out / "comparison.json", report)
        print(stage, len(rows), len(diffs), flush=True)

    export(out, report)


if __name__ == "__main__":
    main()
