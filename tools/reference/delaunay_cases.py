#!/usr/bin/env python3
"""Writes tests/golden/delaunay/triangles.txt: triangulations made by lasR's
own delaunator (spec AL-1), and frozen.txt beside it: triangulations with frozen
triangles made by lasR's incremental code (AL-6), spikefree.txt: surfaces of
lasR's spikefree (ST-16), and ptd.txt: the classes of lasR's classify_with_ptd
(AL-10), for the tier 1 tests of lasrust-algo; and
ptd_large.txt: those of three whole clouds, for its test of the large fixtures. For
each cloud it has a line `S <name> <points> <distance> <angle> <res> <spacing>`, and
lines `C` with two points in each hexadecimal digit, the first in the higher bits: 1
for ground, 2 for an outlier, 0 for the rest. ptd_jittered.txt has the same of a
cloud that is made here, whose every outlier has to agree.

Run inside the reference image, through run.sh:

    tools/reference/run.sh delaunay            # write the files
    tools/reference/run.sh delaunay --check    # fail if one would change

delaunay_cases.cpp is compiled against src/vendor/delaunator and the predicates
of src/vendor/hporro of lasR's source in the image (/opt/lasr/src), and
frozen_cases.cpp against all of the latter, spikefree_cases.cpp and ptd_cases.cpp
against src/vendor/spikefree and src/vendor/ptd too, with the compiler and the flags R
built lasR with, then run on points of lasR's Topography.las and on generated
points. The files name no commit: they change only when lasR's results change.
"""

import argparse
import struct
import subprocess
import sys
import tempfile
from pathlib import Path

from grid_cases import HERE, ROOT, r_config

OUTPUT = ROOT / "tests" / "golden" / "delaunay"


def corner(path: Path, count: int, classes: set) -> list:
    """The stored X, Y and Z of the points of some classes nearest to the
    south-west corner of a LAS file of formats 0 to 5, by the larger of the two
    distances."""
    data = path.read_bytes()
    start, = struct.unpack_from("<I", data, 96)
    form, length, points = struct.unpack_from("<BHI", data, 104)
    assert form < 6
    records = range(start, start + points * length, length)
    found = [struct.unpack_from("<iii", data, r) for r in records
             if data[r + 15] & 31 in classes]
    west = min(x for x, _, _ in found)
    south = min(y for _, y, _ in found)
    found.sort(key=lambda p: (max(p[0] - west, p[1] - south), p))
    return found[:count]


def random_numbers(seed: int):
    """Numbers from 0 to 2^31 - 1, the same everywhere."""
    while True:
        seed = (seed * 6364136223846793005 + 1442695040888963407) % 2**64
        yield seed >> 33


def sets(lasr: Path):
    topography = lasr / "inst" / "extdata" / "Topography.las"
    yield "topography", [p[:2] for p in corner(topography, 500, {2})]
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


def frozen_sets(lasr: Path):
    """Points in the order of their insertion, the highest first and then by
    their place, with the longest side and the least drop that freeze."""
    def highest(points: list) -> list:
        return sorted(points, key=lambda p: -p[2])

    topography = lasr / "inst" / "extdata" / "Topography.las"
    yield "topography", 10000, 2000, highest(corner(topography, 800, {1, 2}))
    numbers = random_numbers(2)
    yield "spread", 1500, 200, highest(
        [(next(numbers) % 10000, next(numbers) % 10000, next(numbers) % 1000)
         for _ in range(500)])
    # The point 3 freezes the triangle of the first three, whose side from 0 to
    # 2 has the point 5.
    yield "side", 150, 10, [(0, 0, 100), (0, 100, 100), (100, 0, 100),
                            (20, 30, 50), (100, 100, 40), (50, 0, 30),
                            (50, -100, 20), (40, -10, 10)]


def spikefree_sets():
    """Clouds of a canopy in steps of 0.001: crowns, and pulses that went through
    them. No two points have one height, and no places are regular, so that nothing
    is left open to the order of the points."""
    numbers = random_numbers(3)
    heights = set()

    def canopy(count: int, side: int, west: int, south: int) -> list:
        crowns = [(next(numbers) % side, next(numbers) % side,
                   2000 + next(numbers) % 3000, 8000 + next(numbers) % 12000)
                  for _ in range(side * side // 20_000_000)]
        points = []
        while len(points) < count:
            x, y = next(numbers) % side, next(numbers) % side
            top = max([h - 2 * h * ((x - a)**2 + (y - b)**2) // (3 * r * r)
                       for a, b, r, h in crowns
                       if (x - a)**2 + (y - b)**2 < r * r], default=0)
            through = next(numbers) % 4 == 0
            z = (next(numbers) % (top + 1) if through else top)
            z += next(numbers) % 400
            if z in heights:
                continue
            heights.add(z)
            points.append((west + x, south + y, z, int(next(numbers) % 5 > 0)))
        return points

    yield "short", "0.5", "0.5", canopy(700, 25000, 0, 0)
    yield "long", "2", "0.5", canopy(700, 25000, -7300, -12600)
    yield "longest", "8", "3", canopy(400, 25000, 499987654, 5000123456 % 2**31)
    # So fine that the first points stand in cells of 2.
    yield "fine", "0.1", "0.01", canopy(900, 15000, 1500, 2700)
    # The distance from the density, where it changes.
    yield "adaptive", "0", "0.5", (canopy(700, 20000, 2400, 800)
                                   + canopy(60, 20000, 22400, 800))
    # Two points on each side of a box of whole cells of 5 and 10, which show that
    # those of the south and the east side are in the last cells. More on one side
    # would be on one line of the hull, where lasR's result is one of several.
    numbers = random_numbers(46)
    edges = canopy(300, 15000, 2000, 1000)
    for k in range(8):
        along, edge = 1 + next(numbers) % 14998, k // 2 % 2 * 15000
        x, y = (along, edge) if k % 2 else (edge, along)
        z = next(numbers) % 20000
        while z in heights:
            z += 1
        heights.add(z)
        edges.append((2000 + x, 1000 + y, z, 1))
    yield "edges", "0", "0.5", edges


def ground_sets(lasr: Path):
    """Points for classify_with_ptd, with the scale and the parameters distance,
    angle, res, spacing and max_iter."""
    numbers = random_numbers(3)

    def terrain(count: int, side: int, step: int, height: int) -> list:
        # Slopes, a building of 12 m, plants, and a few points far below and
        # above. Heights are multiples of `height`, so that many are equal.
        points = []
        for _ in range(count):
            x, y = next(numbers) % side, next(numbers) % side
            z = x // 10 + abs(y - side // 2) // 5
            if side // 3 < x < side // 3 + 12000 and side // 3 < y < side // 3 + 12000:
                z += 6000
            elif next(numbers) % 3 == 0:
                z += next(numbers) % 4000
            elif next(numbers) % 60 == 0:
                z += next(numbers) % 6000 - 3000
            points.append((x * step, y * step, z // height * height))
        return points

    yield "terrain", "0.001 1 30 15 0.25 50", terrain(1500, 50000, 1, 100)
    yield "wide", "0.001 1.5 12 10 1 50", terrain(800, 60000, 1, 500)
    yield "coarse", "0.001 3 80 20 6 50", terrain(900, 60000, 1, 500)
    yield "seeds", "0.001 1 30 10 0.25 0", terrain(300, 40000, 1, 100)
    yield "once", "0.001 1 30 10 0.25 1", terrain(500, 40000, 1, 100)
    # No plane through three points is near three quarters of those around, so that
    # the first of several that are near as many counts.
    yield "rough", "0.001 50 89 10 0.25 50", [
        (next(numbers) % 40000, next(numbers) % 40000, next(numbers) % 4000)
        for _ in range(1500)]
    yield "one", "0.01 1 30 10 0.25 50", [(1234, 5678, 9)]
    yield "line", "0.01 1 30 5 0.25 50", [(137 * i, 30, i % 7) for i in range(60)]


def jittered():
    """20,000 points for classify_with_ptd, one in each square of 0.7 m, in steps of
    0.05 mm: none lies on a side of a triangle. Slopes with plants, and points far
    below and above. The numbers are such that lasR finds the same when it leaves no
    cell out (V322). crates/lasrust-algo/tests/ptd_golden.rs makes the same."""
    numbers = random_numbers(4)
    for i in range(20000):
        x = i % 142 * 14000 + next(numbers) % 14000
        y = i // 142 * 14000 + next(numbers) % 14000
        z = x // 20 + abs(y - 1000000) // 16 + next(numbers) % 1200
        kind = next(numbers) % 40
        if kind < 8:
            z += next(numbers) % 80000
        elif kind == 8:
            z -= next(numbers) % 40000
        elif kind == 9:
            z += next(numbers) % 180000
        yield x, y, z


PTD = ["ptd/PTD.cpp", "hporro/delaunay.cpp", "hporro/index.cpp",
       "hporro/pred3d.cpp"]


def large(lasr: Path) -> str:
    """The classes of whole clouds, with the parameters of lasR's builder."""
    lines = []
    for name in ("Topography", "MixedConifer", "Megaplot"):
        data = (lasr / "inst" / "extdata" / f"{name}.las").read_bytes()
        start, = struct.unpack_from("<I", data, 96)
        length, count = struct.unpack_from("<HI", data, 105)
        points = b"".join(data[r:r + 12] for r in
                          range(start, start + count * length, length))
        lines.append(coded(lasr, name, data[131:179] + points, count))
    return "".join(lines)


def coded(lasr: Path, name: str, cloud: bytes, count: int) -> str:
    """The lines `S` and `C` of a cloud."""
    found = run(lasr, "ptd_cases.cpp", PTD, cloud, "2", "30", "10", "0.25")
    assert len(found) == count
    code = [{1: 0, 2: 1, 7: 2}[c] for c in found] + [0]
    digits = "".join(f"{4 * a + b:x}" for a, b in
                     zip(code[:-1:2], code[1::2], strict=True))
    lines = [f"S {name} {count} 2 30 10 0.25\n"]
    lines.extend(f"C {digits[i:i + 96]}\n" for i in range(0, len(digits), 96))
    return "".join(lines)


def table(lasr: Path, program: str, sources: list, text: list) -> str:
    return run(lasr, program, sources, "".join(text).encode()).decode()


def run(lasr: Path, program: str, sources: list, given: bytes, *numbers: str) -> bytes:
    """What a program prints for its input; with numbers what it writes to a file
    for the cloud in another."""
    vendor = lasr / "src" / "vendor"
    with tempfile.TemporaryDirectory() as tmp:
        exe = Path(tmp) / "cases"
        command = [*r_config("CXX"), *r_config("CXXFLAGS"), "-I", str(vendor),
                   str(HERE / program), *(str(vendor / s) for s in sources),
                   "-o", str(exe)]
        subprocess.run(command, check=True)
        if not numbers:
            return subprocess.run([str(exe)], check=True, capture_output=True,
                                  input=given).stdout
        cloud, out = Path(tmp) / "cloud", Path(tmp) / "classes"
        cloud.write_bytes(given)
        subprocess.run([str(exe), str(cloud), *numbers, str(out)], check=True,
                       capture_output=True)
        return out.read_bytes()


def tables(lasr: Path):
    text = []
    for name, points in sets(lasr):
        text.append(f"S {name} {len(points)}\n")
        text.extend(f"P {x} {y}\n" for x, y in points)
    yield "triangles.txt", table(
        lasr, "delaunay_cases.cpp",
        ["delaunator/delaunator.cpp", "hporro/pred3d.cpp"], text)
    text = []
    for name, side, drop, points in frozen_sets(lasr):
        text.append(f"S {name} {len(points)} {side} {drop}\n")
        text.extend(f"P {x} {y} {z}\n" for x, y, z in points)
    yield "frozen.txt", table(
        lasr, "frozen_cases.cpp",
        ["hporro/delaunay.cpp", "hporro/index.cpp", "hporro/pred3d.cpp"], text)
    text = []
    for name, distance, drop, points in spikefree_sets():
        text.append(f"S {name} {len(points)} {distance} {drop}\n")
        text.extend(f"P {x} {y} {z} {kept}\n" for x, y, z, kept in points)
    yield "spikefree.txt", table(
        lasr, "spikefree_cases.cpp",
        ["spikefree/Spikefree.cpp", "hporro/delaunay.cpp", "hporro/index.cpp",
         "hporro/pred3d.cpp"], text)
    text = []
    for name, parameters, points in ground_sets(lasr):
        text.append(f"S {name} {len(points)} {parameters}\n")
        text.extend(f"P {x} {y} {z}\n" for x, y, z in points)
    yield "ptd.txt", table(lasr, "ptd_cases.cpp", PTD, text)
    yield "ptd_large.txt", large(lasr)
    points = list(jittered())
    cloud = struct.pack("<6d", *[0.00005] * 3, *[0.0] * 3)
    cloud += b"".join(struct.pack("<iii", *p) for p in points)
    yield "ptd_jittered.txt", coded(lasr, "jittered", cloud, len(points))


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--check", action="store_true",
                        help="change nothing, fail if a file would change")
    parser.add_argument("--lasr", default="/opt/lasr/src",
                        help="lasR's source (default: the image's)")
    args = parser.parse_args()

    changed = 0
    for name, text in tables(Path(args.lasr)):
        output = OUTPUT / name
        count = {tag: sum(line.startswith(tag) for line in text.splitlines())
                 for tag in "SPTR"}
        what = (f"{output.relative_to(ROOT)} %s: {count['S']} sets, "
                f"{count['P']} points, {count['T']} triangles, {count['R']} rows")
        if not args.check:
            OUTPUT.mkdir(parents=True, exist_ok=True)
            output.write_text(text, "utf-8")
            print(what % "written")
        elif output.exists() and output.read_text("utf-8") == text:
            print(what % "up to date")
        else:
            print(f"{output.relative_to(ROOT)} would change", file=sys.stderr)
            changed = 1
    return changed


if __name__ == "__main__":
    sys.exit(main())
