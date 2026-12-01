"""复用已登记的 forge-probe Ninja 编译参数和解码对象，链接静态核心读回探针。"""
import argparse
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory


def ninja_path(path):
    return str(path).replace("$", "$$").replace(" ", "$ ").replace(":", "$:")


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("forge_build", type=Path)
    p.add_argument("output", type=Path)
    args = p.parse_args()
    cache, out = args.forge_build.resolve(), args.output.resolve()
    lines = (cache / "build.ninja").read_text().splitlines()
    main_obj, = (line.split(":", 1)[0].removeprefix("build ") for line in lines
                 if line.startswith("build ") and line.endswith("/forge-driver.cpp"))
    link, = (line.split(": link ")[1].split() for line in lines if line.startswith("build forge-probe:"))
    link.remove(main_obj)
    with TemporaryDirectory(dir=out.parent) as temp:
        obj = ninja_path(Path(temp) / "trace.o")
        rules = Path(temp) / "trace.ninja"
        rules.write_text(f"include build.ninja\nbuild {obj}: cc {ninja_path(Path(__file__).with_name('trace.cpp').resolve())}\n"
                         f"build {ninja_path(out)}: link {obj} {' '.join(link)}\n")
        subprocess.run(["ninja", "-C", cache, "-f", rules, out], check=True)


if __name__ == "__main__":
    main()
