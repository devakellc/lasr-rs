#!/usr/bin/env python3
"""Writes tests/golden/csf: what lasR's cloth simulation makes of clouds on one
thread (spec ST-18), for the tests of lasrust-algo.

Run inside the reference image, through run.sh:

    tools/reference/run.sh csf            # write the directory
    tools/reference/run.sh csf --check    # fail if a file would change

csf_cases.cpp is compiled with the compiler and the flags R built lasR with, and
linked against the lasR.so of the R package in the image: the code that runs is
lasR's own. The clouds are made here, into clouds.bin, or are lasR's large
fixtures, read from the data directory. The files hold no commit: they change
only when lasR's results change.
"""

import argparse
import math
import struct
import subprocess
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
OUTPUT = HERE.parent.parent / "tests" / "golden" / "csf"
DATA = Path("/data/lasr")

# slope_smooth, rigidness, iterations, class_threshold, cloth_resolution,
# time_step: the defaults of the stage.
DEFAULT = (0, 1, 500, 0.5, 0.5, 0.65)


def but(**changes) -> tuple:
    names = ("smooth", "rigidness", "iterations", "threshold", "resolution", "time")
    assert set(changes) <= set(names)
    return tuple(changes.get(n, d) for n, d in zip(names, DEFAULT))


SMOOTH = but(smooth=1)


def random(seed: int):
    """Numbers from 0 to 1 that no version of Python changes."""
    state = seed
    while True:
        state = (state * 6364136223846793005 + 1442695040888963407) % 2**64
        yield (state >> 40) / 2**24


def terrain(count: int, width: float, height: float, seed: int, keep=None,
            units=100) -> list:
    """Hills with a step of 3 m, trees on a third of the points, and a building;
    in units of which a metre has so many."""
    r, points = random(seed), []
    while len(points) < count:
        x, y = next(r) * width, next(r) * height
        above, tree = next(r), next(r) < 0.33
        if keep and not keep(x / width, y / height):
            continue
        z = 100 + 2 * math.sin(x / 7) + 0.15 * y + (3 if x > 0.7 * width else 0)
        if 0.2 < x / width < 0.4 and 0.3 < y / height < 0.6:
            z += 6
        elif tree:
            z += 12 * above
        points.append((round(units * x), round(units * y), round(units * z)))
    return points


def corners(x: float, y: float) -> bool:
    return (x < 0.15 and y < 0.2) or (x > 0.9 and y > 0.85)


def others(x: float, y: float) -> bool:
    return (x > 0.85 and y < 0.2) or (x < 0.1 and y > 0.7) or (0.4 < x < 0.5 and 0.4 < y < 0.5)


# (scale, offsets, points, cases)
MADE = (
    (0.01, (0, 0, 0), terrain(700, 15, 12, 1), (
        DEFAULT, SMOOTH, but(rigidness=0, iterations=80), but(rigidness=2),
        but(rigidness=3, smooth=1), but(rigidness=14, iterations=60),
        but(rigidness=15, iterations=60), but(iterations=0), but(iterations=1),
        but(resolution=1), but(resolution=0.3, iterations=100),
        but(threshold=0.1), but(time=1.3, smooth=1), but(resolution=50),
        # So far from their particles that points are not near any.
        but(resolution=300000, smooth=1))),
    # Coordinates in which a step of 0.001 is about their last bit but 20.
    (0.001, (9999990, 10000000, -20), terrain(500, 10, 8, 2, units=1000), (
        DEFAULT, but(resolution=0.3, smooth=1, iterations=100),
        but(resolution=0.1, iterations=5))),
    # Rows and columns without points, whose particles search their neighbours.
    (0.01, (0, 0, 0), terrain(120, 16, 13, 3, corners), (
        DEFAULT, SMOOTH, but(smooth=1, resolution=0.7))),
    # Heights about 0, so that a height minus the way to it is not that height.
    (0.01, (0, 0, -102), terrain(150, 14, 12, 4, others), (DEFAULT, SMOOTH)),
    (0.01, (0, 0, -102), terrain(500, 12, 12, 6), (SMOOTH,)),
    (0.01, (0, 0, 0), terrain(5, 12, 12, 5), (DEFAULT, SMOOTH)),
    (0.01, (0, 0, 0), [(0, 0, 0), (1000, 900, 100)], (DEFAULT, SMOOTH)),
    # One place, one line along each axis, a plane.
    (0.01, (0, 0, 0), [(5, 5, 5)], (DEFAULT, SMOOTH)),
    (0.01, (0, 0, 0), [(5, 5, 300), (5, 5, 5), (5, 5, 800)], (DEFAULT, SMOOTH)),
    (0.01, (0, 0, 0), [(37 * i, 5, 10 * (i % 4)) for i in range(60)], (DEFAULT, SMOOTH)),
    (0.01, (0, 0, 0), [(5, 37 * i, 10 * (i % 4)) for i in range(60)], (DEFAULT, SMOOTH)),
    (0.01, (0, 0, 0), [(50 * i, 50 * j, 700) for i in range(20) for j in range(20)],
     (DEFAULT, SMOOTH)),
    # Heights that count as none: of all points, and of some.
    (0.01, (0, 0, 1e10), [(90 * i, 70 * i, i) for i in range(12)], (DEFAULT, SMOOTH)),
    (0.01, (0, 0, 9999999990), [(90 * i, 70 * i, 200 * i) for i in range(12)],
     (DEFAULT, SMOOTH)),
)

LARGE = (
    ("Topography.las", (DEFAULT, SMOOTH, but(rigidness=3, resolution=1, smooth=1))),
    ("MixedConifer.las", (DEFAULT, SMOOTH, but(resolution=0.3, threshold=0.2),
                          but(rigidness=2, time=1, smooth=1))),
)


def r_config(name: str) -> list:
    out = subprocess.run(["R", "CMD", "config", name], check=True,
                         capture_output=True, text=True).stdout
    return out.split()


def build(lasr: Path, exe: Path) -> None:
    source = lasr / "src" / "src"
    library = lasr / "rlib" / "lasR" / "libs"
    subprocess.run([*r_config("CXX"), "-std=c++17", *r_config("CXXFLAGS"),
                    "-DNDEBUG", f"-I{source / 'vendor'}", f"-I{source / 'LASRcore'}",
                    str(HERE / "csf_cases.cpp"), "-o", str(exe),
                    str(library / "lasR.so"), f"-Wl,-rpath,{library}",
                    "-Wl,-rpath,/usr/lib/R/lib", "-L/usr/lib/R/lib", "-lR"], check=True)


def coordinates(scale, offsets, points):
    return [tuple(s * v + o for s, v, o in zip(scale, p, offsets)) for p in points]


def las(path: Path) -> list:
    data = path.read_bytes()
    start, = struct.unpack_from("<I", data, 96)
    width, = struct.unpack_from("<H", data, 105)
    points = [struct.unpack_from("<3i", data, at)
              for at in range(start, len(data) - width + 1, width)]
    return coordinates(struct.unpack_from("<3d", data, 131),
                       struct.unpack_from("<3d", data, 155), points)


def run(exe: Path, clouds) -> str:
    """A line for each case: the cloud, the parameters, and what lasR gives."""
    names, stdin = [], []
    for name, points, cases in clouds:
        packed = b"".join(struct.pack("<3d", *p) for p in points)
        for case in cases:
            names.append(" ".join(str(v) for v in (name, *case)))
            stdin.append(struct.pack("<q3i3f", len(points), *case) + packed)
    out = subprocess.run([str(exe)], input=b"".join(stdin), check=True,
                         capture_output=True).stdout.decode().splitlines()
    assert len(out) == len(names)
    head = ("# cloud slope_smooth rigidness iterations class_threshold cloth_resolution "
            "time_step: particles, digest of their heights, ground points, digest of the "
            "classes\n")
    return head + "".join(f"{name} {line}\n" for name, line in zip(names, out))


def files(exe: Path, data: Path) -> dict:
    clouds = b"".join(
        struct.pack("<i4d", len(points), scale, *offsets)
        + b"".join(struct.pack("<3i", *p) for p in points)
        for scale, offsets, points, _ in MADE)
    made = [(i, coordinates((scale,) * 3, offsets, points), cases)
            for i, (scale, offsets, points, cases) in enumerate(MADE)]
    large = [(name, las(data / name), cases) for name, cases in LARGE]
    return {
        "clouds.bin": clouds,
        "cases.txt": run(exe, made).encode(),
        "large.txt": run(exe, large).encode(),
    }


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--check", action="store_true",
                        help="fail if a file would change, write nothing")
    parser.add_argument("--lasr", type=Path, default=Path("/opt/lasr"))
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as tmp:
        exe = Path(tmp) / "csf_cases"
        build(args.lasr, exe)
        made = files(exe, DATA)
    if args.check:
        found = {p.name: p.read_bytes() for p in OUTPUT.iterdir()} if OUTPUT.is_dir() else {}
        changed = sorted(n for n in made.keys() | found.keys() if made.get(n) != found.get(n))
        for name in changed:
            print(f"tests/golden/csf/{name} would change", file=sys.stderr)
        return 1 if changed else 0
    OUTPUT.mkdir(parents=True, exist_ok=True)
    for name, content in made.items():
        (OUTPUT / name).write_bytes(content)
    return 0


if __name__ == "__main__":
    sys.exit(main())
