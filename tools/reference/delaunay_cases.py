#!/usr/bin/env python3
"""Writes tests/golden/delaunay/triangles.txt: triangulations made by lasR's
own delaunator (spec AL-1), for the tier 1 test of lasr-algo.

Run inside the reference image, through run.sh:

    tools/reference/run.sh delaunay            # write the file
    tools/reference/run.sh delaunay --check    # fail if it would change

delaunay_cases.cpp is compiled against src/vendor/delaunator and the predicates
of src/vendor/hporro of lasR's source in the image (/opt/lasr/src), with the
compiler and the flags R built lasR with, then run on ground points of lasR's
Topography.las and on generated points. The file names no commit: it changes
only when lasR's results change.
"""

import argparse
import struct
import subprocess
import sys
import tempfile
from pathlib import Path

from grid_cases import HERE, ROOT, r_config

OUTPUT = ROOT / "tests" / "golden" / "delaunay" / "triangles.txt"


def ground(path: Path, count: int) -> list:
    """The stored X and Y of the ground points nearest to the south-west corner
    of a LAS file of formats 0 to 5, by the larger of the two distances."""
    data = path.read_bytes()
    start, = struct.unpack_from("<I", data, 96)
    form, length, points = struct.unpack_from("<BHI", data, 104)
    assert form < 6
    records = range(start, start + points * length, length)
    found = [struct.unpack_from("<ii", data, r) for r in records
             if data[r + 15] & 31 == 2]
    west = min(x for x, _ in found)
    south = min(y for _, y in found)
    found.sort(key=lambda p: (max(p[0] - west, p[1] - south), p))
    return found[:count]


def random_numbers(seed: int):
    """Numbers from 0 to 2^31 - 1, the same everywhere."""
    while True:
        seed = (seed * 6364136223846793005 + 1442695040888963407) % 2**64
        yield seed >> 33


def sets(lasr: Path):
    yield "topography", ground(lasr / "inst" / "extdata" / "Topography.las", 500)
    numbers = random_numbers(1)

    def spread(count: int, width: int, height: int) -> list:
        return [(next(numbers) % width, next(numbers) % height)
                for _ in range(count)]

    yield "spread", spread(300, 100000, 100000)
    yield "strip", spread(200, 200000, 300)
    yield "dense", spread(300, 25, 25)
    yield "grid", [(100 * (i % 12), 100 * (i // 12)) for i in range(144)]
    # The whole points on a circle, whose radius is 65.
    yield "circle", [(x, y) for x in range(-65, 66) for y in range(-65, 66)
                     if x * x + y * y == 65 * 65]


def table(lasr: Path) -> str:
    text = []
    for name, points in sets(lasr):
        text.append(f"S {name} {len(points)}\n")
        text.extend(f"P {x} {y}\n" for x, y in points)
    vendor = lasr / "src" / "vendor"
    with tempfile.TemporaryDirectory() as tmp:
        exe = Path(tmp) / "delaunay_cases"
        command = [*r_config("CXX"), *r_config("CXXFLAGS"), "-I", str(vendor),
                   str(HERE / "delaunay_cases.cpp"),
                   str(vendor / "delaunator" / "delaunator.cpp"),
                   str(vendor / "hporro" / "pred3d.cpp"), "-o", str(exe)]
        subprocess.run(command, check=True)
        return subprocess.run([str(exe)], check=True, capture_output=True,
                              text=True, input="".join(text)).stdout


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--check", action="store_true",
                        help="change nothing, fail if the file would change")
    parser.add_argument("--lasr", default="/opt/lasr/src",
                        help="lasR's source (default: the image's)")
    args = parser.parse_args()

    text = table(Path(args.lasr))
    count = {tag: sum(line.startswith(tag) for line in text.splitlines())
             for tag in "SPT"}
    what = (f"{OUTPUT.relative_to(ROOT)} %s: {count['S']} sets, {count['P']} "
            f"points, {count['T']} triangles")
    if args.check:
        current = OUTPUT.read_text("utf-8") if OUTPUT.exists() else None
        if current != text:
            print(f"{OUTPUT.relative_to(ROOT)} would change", file=sys.stderr)
            return 1
        print(what % "up to date")
        return 0
    OUTPUT.parent.mkdir(parents=True, exist_ok=True)
    OUTPUT.write_text(text, "utf-8")
    print(what % "written")
    return 0


if __name__ == "__main__":
    sys.exit(main())
