#!/usr/bin/env python3
"""Writes tests/golden/tops: the tops that lasR's `local_maximum` finds, for the
tests of the kernel of lasrust-algo (spec FX-30 to FX-32).

Run inside the reference image, through run.sh:

    tools/reference/run.sh tops            # write tests/golden/tops
    tools/reference/run.sh tops --check    # fail if a file would change

A line of `<cloud>.txt` is what was asked and what was found:

    points <min height> <windows> <points>
    cells <min height> <windows> <tops>

`<windows>` is one window, or `<min>/<step>/<window>,<window>,…` for windows that go
by the height. `<points>` are the numbers of the points in the file, separated by
commas; of several at one place the first. `<tops>` are X, Y and Z, separated by
slashes, of cells of 1 m that hold the highest Z.

lasR runs on one thread and in one chunk, which gives the same tops every time (V380).
"""

import argparse
import json
import struct
import subprocess
import sys
import tempfile
from pathlib import Path

from osgeo import ogr

ogr.UseExceptions()

ROOT = Path(__file__).resolve().parents[2]
OUTPUT = ROOT / "tests" / "golden" / "tops"
DATA = ROOT / "tests" / "data"
LARGE = Path("/data/lasr")

VARIABLE = "5/7.5/2,6,3.5"
WHOLE = [("points", 2, "3"), ("points", 2, "5"), ("points", 2, VARIABLE), ("cells", 2, "5")]
CLOUDS = {
    "Example": (DATA / "lasr/Example.las", [("points", 0, "1"), ("points", 975, "4")]),
    "extra_byte": (DATA / "lasr/extra_byte.las",
                   [("points", 0, "2"), ("points", 0, "10"), ("points", 0, "0/4/1,8")]),
    "window": (DATA / "synthetic/edges/window.las",
               [("points", 0, "3"), ("points", 0, "4"), ("points", 0, "10"), ("cells", 0, "3")]),
    "MixedConifer": (LARGE / "MixedConifer.las", WHOLE),
    "Megaplot": (LARGE / "Megaplot.las", WHOLE),
}


def stored(path: Path) -> tuple:
    """The number of the first point at each X, Y and Z, with the scales and offsets."""
    las = path.read_bytes()
    start, = struct.unpack_from("<I", las, 96)
    size, count = struct.unpack_from("<HI", las, 105)
    first = {}
    for i in range(count):
        first.setdefault(struct.unpack_from("<3i", las, start + i * size), i)
    numbers = struct.unpack_from("<6d", las, 131)
    return first, numbers[:3], numbers[3:]


def lasr(work: Path, source: Path, kind: str, height: float, windows: str) -> list:
    """X, Y and Z of the tops."""
    out = work / "tops.gpkg"
    out.unlink(missing_ok=True)
    top = {"algoname": "local_maximum", "min_height": height, "use_attribute": "Z",
           "record_attributes": False, "store_in_attribute": "", "output": str(out)}
    if "/" in windows:
        low, step, table = windows.split("/")
        table = [float(w) for w in table.split(",")]
        top |= {"ws": table[0], "ws_lut": table, "ws_lut_min": float(low),
                "ws_lut_step": float(step)}
    else:
        top["ws"] = float(windows)
    stages = [
        {"algoname": "build_catalog", "buffer": 0.0, "chunk": 0.0,
         "files": [str(source)], "independent_files": False},
        {"algoname": "reader"}]
    if kind == "cells":
        stages.append({"algoname": "rasterize", "uid": "cells", "res": 1, "window": 1,
                       "method": ["max"]})
        top["connect"] = "cells"
    stages.append(top)
    pipeline = {
        "pipeline": [{"filter": [""], "output": "", "uid": str(i), **s}
                     for i, s in enumerate(stages)],
        "processing": {
            "buffer": 0.0, "chunk": 0.0, "independent_files": False, "log_file": "",
            "ncores": [1, 0], "profile_file": "", "progress": False,
            "progress_file": "", "strategy": "sequential", "verbose": False},
    }
    (work / "pipeline.json").write_text(json.dumps(pipeline), "utf-8")
    subprocess.run(["lasr-run", str(work / "pipeline.json"), "-o", str(work / "result.json")],
                   check=True)
    # A layer lives as long as its data set, and a geometry as its feature.
    dataset = ogr.Open(str(out))
    tops = []
    for feature in dataset.GetLayer(0):
        place = feature.GetGeometryRef()
        tops.append((place.GetX(), place.GetY(), place.GetZ()))
    return tops


def table(source: Path, cases: list) -> str:
    text = ["# The tops that lasR finds, made by tools/reference/tops.py."]
    first, scales, offsets = stored(source)
    with tempfile.TemporaryDirectory() as tmp:
        for kind, height, windows in cases:
            tops = lasr(Path(tmp), source, kind, height, windows)
            if kind == "points":
                steps = (tuple(round((v - o) / s) for v, s, o in zip(top, scales, offsets))
                         for top in tops)
                found = [str(i) for i in sorted(first[top] for top in steps)]
            else:
                found = ["/".join(f"{v:.10g}" for v in top)
                         for top in sorted(tops, key=lambda top: (-top[1], top[0]))]
            print(f"{source.name}: {kind} {height} {windows}: {len(found)}", flush=True)
            assert found and len(found) == len(set(found))
            text.append(f"{kind} {height} {windows} {','.join(found)}")
    return "\n".join(text) + "\n"


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--check", action="store_true",
                        help="change nothing, fail if a file would change")
    args = parser.parse_args()
    changed = False
    for name, (source, cases) in CLOUDS.items():
        path = OUTPUT / f"{name}.txt"
        text = table(source, cases)
        same = path.exists() and path.read_text("utf-8") == text
        if args.check:
            changed |= not same
            print(f"{path.relative_to(ROOT)} {'up to date' if same else 'would change'}")
        else:
            path.write_text(text, "utf-8")
            print(f"{path.relative_to(ROOT)} written, {len(text)} bytes")
    return int(changed)


if __name__ == "__main__":
    sys.exit(main())
