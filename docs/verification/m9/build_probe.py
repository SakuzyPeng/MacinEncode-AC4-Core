"""复用已登记的 ICLForge 构建对象，独立链接本目录的 probe.cpp。"""

import argparse
import shlex
import subprocess
from pathlib import Path
from tempfile import TemporaryDirectory


def build(folder, output):
    folder = folder.resolve()
    lines = (folder / "build.ninja").read_text().splitlines()
    command = shlex.split(next(line.split(" = ", 1)[1] for line in lines if line.startswith("  command = ")))
    (main,) = [
        line.split(":", 1)[0].removeprefix("build ")
        for line in lines
        if line.startswith("build ") and line.endswith("/forge-driver.cpp")
    ]
    objects = next(
        line.split(": link ")[1].split() for line in lines if line.startswith("build forge-probe:")
    )
    objects.remove(main)
    with TemporaryDirectory() as tmp:
        obj = Path(tmp) / "probe.o"
        subprocess.run(
            [
                *command[: command.index("-MMD")],
                "-Wall",
                "-Wextra",
                "-Werror",
                "-c",
                Path(__file__).with_name("probe.cpp"),
                "-o",
                obj,
            ],
            check=True,
        )
        subprocess.run(
            [
                command[0],
                "-mmacosx-version-min=15.0",
                obj,
                *(folder / name for name in objects),
                "-o",
                output,
            ],
            check=True,
        )


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("forge_build", type=Path)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    build(args.forge_build, args.output)
