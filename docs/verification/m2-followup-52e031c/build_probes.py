"""在 macOS arm64 复用 ADR-0004 的标量 ICLForge 构建目录，链接两份实解驱动。"""

import argparse
from pathlib import Path
import re
import shlex
import subprocess

HERE = Path(__file__).resolve().parent


def ninja_path(path):
    return str(path).replace("$", "$$").replace(" ", "$ ").replace(":", "$:")


def build(source, cache, out):
    libs = source / "libs"
    manifest = (libs / "ac4/CMakeLists.txt").read_text()
    cache.mkdir(parents=True, exist_ok=True)
    out.mkdir(parents=True, exist_ok=True)
    gen = cache / "include"
    for lib in ("ac4", "ac3", "base", "objects", "render", "dsp"):
        header = gen / "iclforge" / lib / "export.hpp"
        if not header.exists():
            header.parent.mkdir(parents=True, exist_ok=True)
            macro = "ICLFORGE_" + lib.upper()
            header.write_text(f"#pragma once\n#define {macro}_EXPORT\n#define {macro}_NO_EXPORT\n")
    includes = [gen, *(libs / p for p in (
        "base/variants/arch-aarch64", "base/internal", "ac4/include", "ac4/src", "dsp/include", "dsp/src",
        "dsp/variants/decode-scalar-float64", "base/include", "base/variants/profiling-tracy_disabled",
        "render/include", "objects/include", "ac3/include")), source / "apps/shared/media/src"]
    flags = shlex.join(["-std=c++23", "-O1", "-ffp-contract=off", "-fvisibility=hidden",
                       "-mmacosx-version-min=15.0", *("-I" + str(p) for p in includes)]).replace("$", "$$")
    rules = ["rule cc", f"  command = /usr/bin/clang++ {flags} -MMD -MF $out.d -c $in -o $out",
             "  depfile = $out.d", "  deps = gcc", "rule link",
             "  command = /usr/bin/clang++ -mmacosx-version-min=15.0 $in -o $out"]

    def sources(group):
        listing = re.search(rf"set\(_ac4_{group}_sources\s+([^)]+)\)", manifest)[1]
        return [(libs / "ac4" / s.replace("${_dsp_tiered}", "../dsp/src/tiered")).resolve() for s in listing.split()]

    def compile_unit(src, obj):
        if not src.is_file():
            raise FileNotFoundError(src)
        rules.append(f"build {ninja_path(obj)}: cc {ninja_path(src)}")
        return ninja_path(obj)

    decoder = [s for group in ("decoder", "meta", "inspector", "kernel") for s in sources(group)]
    decoder += [libs / "render/src/spatial.cpp", source / "apps/shared/media/src/ac4_object_render.cpp"]
    # 与登记构建相同的目标名及顺序，已有的解码与编码对象均可直接参与链接。
    objects = [compile_unit(s, f"obj{i}.o") for i, s in enumerate(decoder)]
    encoder = [compile_unit(s, f"m2_reference_writer_{i}.o") for i, s in enumerate(sources("encoder"))]
    for name, src, deps in (("forge-probe", HERE.parent / "m6-acceptance-863bd0f/forge-probe.cpp", objects),
                            ("object-probe", HERE / "object_probe.cpp", objects + encoder)):
        main = compile_unit(src, out / (name + ".o"))
        rules.append(f"build {ninja_path(out / name)}: link {' '.join(deps)} {main}")
    recipe = out / "probes.ninja"
    recipe.write_text("\n".join(rules) + "\n")
    subprocess.run(["ninja", "-j4", "-C", cache, "-f", recipe, out / "forge-probe", out / "object-probe"], check=True)


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("iclforge_source", type=Path)
    p.add_argument("forge_build", type=Path)
    p.add_argument("output_directory", type=Path)
    args = p.parse_args()
    build(args.iclforge_source.resolve(), args.forge_build.resolve(), args.output_directory.resolve())
