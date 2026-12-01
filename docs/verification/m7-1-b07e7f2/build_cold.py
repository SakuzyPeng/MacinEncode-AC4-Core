"""用 M6 forge-probe 已登记的 ICLForge 链接对象编译 cold.cpp。"""

import argparse
from pathlib import Path
import shlex
import subprocess
from tempfile import TemporaryDirectory

if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("forge_build", type=Path)
    p.add_argument("output", type=Path)
    args = p.parse_args()
    build = args.forge_build.resolve()
    lines = (build / "build.ninja").read_text().splitlines()
    compile_args = shlex.split(next(l.split(" = ", 1)[1] for l in lines if l.startswith("  command = ")))
    old_main = next(
        l.split(":", 1)[0].removeprefix("build ")
        for l in lines
        if l.startswith("build ") and l.endswith("/forge-driver.cpp")
    )
    objects = next(l.split(": link ")[1].split() for l in lines if l.startswith("build forge-probe:"))
    with TemporaryDirectory() as tmp:
        obj = Path(tmp) / "cold.o"
        subprocess.run(
            [
                *compile_args[: compile_args.index("-MMD")],
                "-c",
                Path(__file__).with_name("cold.cpp"),
                "-o",
                obj,
            ],
            check=True,
        )
        subprocess.run(
            [
                compile_args[0],
                "-mmacosx-version-min=15.0",
                obj,
                *(build / o for o in objects if o != old_main),
                "-o",
                args.output,
            ],
            check=True,
        )
