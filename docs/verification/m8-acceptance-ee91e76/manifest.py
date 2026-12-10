"""仅登记输入与工具的来源、版本和内容哈希，实验媒体留在本机。"""

import argparse
from pathlib import Path
import platform
import subprocess

import numpy
import pypdf
import scipy
import soundfile

from streams import ROOT, save, sha


def main():
    p = argparse.ArgumentParser(description=__doc__)
    for name in ("work", "seek", "cold", "forge", "out"):
        p.add_argument(name, type=lambda s: Path(s).resolve())
    a = p.parse_args()
    sources = {}
    for scene in sorted((a.work / "inputs").iterdir()):
        for f in sorted(scene.iterdir()):
            if f.suffix in (".wav", ".txt"):
                sources[f"{scene.name}/{f.name}"] = sha(f.read_bytes())
    tools = dict(
        mac=a.work / "m3-mac",
        linux=a.work / "m3-linux",
        seek=a.seek,
        cold=a.cold,
        forge=a.forge,
        pack=a.work / "pack",
        gpac_fields=a.work / "gpac-fields",
    )
    versions = dict(
        python=platform.python_version(),
        numpy=numpy.__version__,
        scipy=scipy.__version__,
        soundfile=soundfile.__version__,
        pypdf=pypdf.__version__,
    )
    for key, command in dict(
        rust=["rustc", "-V"],
        drp=["drp", "--version"],
        gpac=["MP4Box", "-version"],
        mediainfo=["mediainfo", "--Version"],
        ffprobe=["ffprobe", "-version"],
    ).items():
        r = subprocess.run(command, check=True, capture_output=True, text=True)
        versions[key] = (r.stdout + r.stderr).strip().splitlines()[: 2 if key == "mediainfo" else 1]
    save(
        a.out,
        dict(
            baseline="ee91e761ce4c52f272f69dd64293fcc6125b8f8c",
            versions=versions,
            spec_manifest_sha256=sha((ROOT / "spec/MANIFEST.json").read_bytes()),
            executable_sha256={name: sha(path.read_bytes()) for name, path in tools.items()},
            inputs_sha256=sources,
        ),
    )


if __name__ == "__main__":
    main()
