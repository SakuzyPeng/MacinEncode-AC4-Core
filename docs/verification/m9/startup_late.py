"""核对第二个入口推迟后实际有声的边界。每个片长按 32 采样网格递增。"""

import argparse
from pathlib import Path

from batch import batch, fingerprint
from measure import Tools
from startup_edges import probe

if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    for field in ("encoder", "linux", "linux_bin", "probe", "work", "output"):
        p.add_argument(field, type=lambda x: Path(x).resolve())
    p.add_argument("--jobs", type=int, default=2)
    a = p.parse_args()
    tools = Tools(a.encoder, a.linux, a.probe, None)
    cases = [
        (n, 2, tail, aspx)
        for tail in (928, 960, 992, 1024, 1056, 1088)
        for n in (5, 7, 9, 11)
        for aspx in (False, True)
        if not (n == 5 and not aspx and tail >= 1056)
    ]
    jobs = [(f"{n}/{k}/{tail}/{int(aspx)}", (n, k, tail, aspx)) for n, k, tail, aspx in cases]
    batch(
        a.jobs,
        a.output,
        fingerprint(["startup_edges", "startup_late"], [a.encoder, a.linux_bin, a.probe]),
        jobs,
        lambda t: probe(tools, a.work, t),
        interval=1,
    )
