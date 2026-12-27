#!/usr/bin/env python3
"""Writes tests/golden/raster_filters: rasters that lasR's `focal` and
`pit_fill` filter (spec ST-21, ST-22), for the tier 1 test of lasrust-algo.

Run inside the reference image, through run.sh:

    tools/reference/run.sh filters            # write the directory
    tools/reference/run.sh filters --check    # fail if a file would change

raster_filter_cases.cpp is compiled with the compiler and the flags R built
lasR with, and linked against the lasR.so of the R package in the image: the
code that runs is lasR's own. The inputs are two rasters of tests/golden, made
by lasR from its fixtures, and three made here. The files hold no commit: they
change only when lasR's results change.
"""

import argparse
import json
import struct
import subprocess
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent.parent
OUTPUT = ROOT / "tests" / "golden" / "raster_filters"
NODATA = -9999.0
FUNCTIONS = ("mean", "median", "sum", "min", "max")
DEFAULT = (3, 0.1, -0.1, 3, 0)


def random(seed: int):
    """Numbers from 0 to 1 that no version of Python changes."""
    state = seed
    while True:
        state = (state * 6364136223846793005 + 1442695040888963407) % 2**64
        yield (state >> 40) / 2**24


def made_holes() -> tuple:
    """Heights with a quarter of the cells empty, and an empty block."""
    ncols, nrows, r = 33, 27, random(1)
    cells = [NODATA if next(r) < 0.25 else round(next(r) * 40, 2)
             for _ in range(ncols * nrows)]
    for row in range(10, 20):
        for col in range(15, 26):
            cells[row * ncols + col] = NODATA
    return ncols, nrows, cells


def made_high() -> tuple:
    """High ground with one low cell, pits, and few empty cells: lasR's test of
    no data by the lowest height of the raster misses here."""
    ncols, nrows, r = 40, 40, random(2)
    cells = [round(2000 + next(r) * 3, 2) for _ in range(ncols * nrows)]
    for row in range(8, 30):
        for col in range(8, 30):
            cells[row * ncols + col] = round(1960 + next(r) * 40, 2)
    for k in range(0, ncols * nrows, 97):
        cells[k] = NODATA
    cells[3 * ncols + 35] = 0.0
    return ncols, nrows, cells


def made_flat() -> tuple:
    """Flat ground at a height that is no binary fraction, with spikes: a mean
    of equal heights can be below them by a last bit."""
    ncols, nrows = 24, 20
    cells = [10.1] * (ncols * nrows)
    for row, col in ((4, 5), (5, 5), (4, 12), (9, 8), (9, 9), (9, 10), (10, 9),
                     (12, 16), (15, 4), (15, 19)):
        cells[row * ncols + col] = 40.1
    return ncols, nrows, cells


def focal(size: float, res: float, functions=FUNCTIONS) -> list:
    return [("focal", (name, size, res)) for name in functions]


def pit_fill(*parameters) -> list:
    return [("pit_fill", p) for p in parameters]


VARIANTS = (DEFAULT, (5, 0.1, -0.1, 3, 0), (3, 0.5, -0.8, 5, 1),
            (7, 0.2, -0.2, 1, 2), (3, 0.1, -0.1, 2, 0), (2, 0.1, -0.1, 3, 3))

# (name, raster of tests/golden or function, cases)
INPUTS = (
    ("conifer", "rasterize_dsm/mixedconifer_dsm.tif",
     focal(9, 2) + pit_fill(*VARIANTS)),
    ("bcts", "rasterize_per_chunk/bcts_1_max.tif",
     focal(20, 5) + pit_fill(*VARIANTS)),
    ("holes", made_holes,
     focal(1, 0.5) + focal(5, 1) + focal(0.6, 0.1) + focal(1.4, 0.1)
     + focal(0.45, 0.1, ("max",)) + focal(0.3, 0.1) + focal(0.44, 0.1, ("max",))
     + focal(0, 1, ("max",)) + focal(1.5, 1, ("mean",)) + focal(100, 1, ("mean", "median"))
     # Every cell but those of the last row and column is a cavity.
     + pit_fill(*VARIANTS, (1, -1, -2, 3, 0),
                # Only a cell without data makes such a Laplacian.
                (3, 1000, -1000, 3, 0), (3, 0, 0, 3, 0))),
    ("high", made_high, pit_fill(DEFAULT, (3, 1, -1, 3, 0), (7, 0.2, -0.2, 1, 2))),
    ("flat", made_flat, pit_fill(DEFAULT, (3, 0.1, -0.1, 3, 1),
                                 (5, 0, 0, 1, 0))),
)


def r_config(name: str) -> list:
    out = subprocess.run(["R", "CMD", "config", name], check=True,
                         capture_output=True, text=True).stdout
    return out.split()


def build(lasr: Path, exe: Path) -> None:
    source = lasr / "src" / "src"
    library = lasr / "rlib" / "lasR" / "libs"
    include = [f"-I{source / d}" for d in
               ("", "LASRcore", "LASRstages", "LASRapi", "LASRreaders", "vendor",
                "vendor/LASlib", "vendor/LASzip")]
    gdal = subprocess.run(["gdal-config", "--cflags", "--libs"], check=True,
                          capture_output=True, text=True).stdout.split()
    # Without USING_R: it needs the headers of R, and Raster is the same.
    subprocess.run([*r_config("CXX"), "-std=c++17", *r_config("CXXFLAGS"),
                    "-DNDEBUG", "-DUSING_GDAL", *include,
                    str(HERE / "raster_filter_cases.cpp"), "-o", str(exe),
                    str(library / "lasR.so"), f"-Wl,-rpath,{library}",
                    "-Wl,-rpath,/usr/lib/R/lib", *gdal, "-lgdal", "-L/usr/lib/R/lib",
                    "-lR"], check=True)


def arguments(kind: str, p: tuple) -> bytes:
    if kind == "focal":
        return struct.pack("<7d", 0, FUNCTIONS.index(p[0]), p[1], p[2], 0, 0, 0)
    return struct.pack("<7d", 1, *p, 0)


def files(lasr: Path) -> dict:
    index = []
    cells = b""
    with tempfile.TemporaryDirectory() as tmp:
        exe = Path(tmp) / "cases"
        build(lasr, exe)
        for name, source, cases in INPUTS:
            if callable(source):
                ncols, nrows, values = source()
                raster = struct.pack(f"<{len(values)}f", *values)
                where = "-"
            else:
                path = ROOT / "tests" / "golden" / source
                header = json.loads(Path(f"{path}.json").read_text("utf-8"))
                ncols, nrows = header["width"], header["height"]
                raster = Path(f"{path}.f32").read_bytes()[:4 * ncols * nrows]
                where = source
            index.append(f"I {name} {ncols} {nrows} {where}")
            if where == "-":
                cells += raster
            given = (struct.pack("<2i", ncols, nrows) + raster
                     + struct.pack("<i", len(cases))
                     + b"".join(arguments(*case) for case in cases))
            out = subprocess.run([str(exe)], input=given, check=True,
                                 capture_output=True).stdout
            assert len(out) == len(raster) * len(cases), (name, len(out))
            for kind, p in cases:
                index.append(" ".join([kind, *map(str, p)]))
            cells += out
    return {"cases.txt": ("\n".join(index) + "\n").encode(), "cells.f32": cells}


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--check", action="store_true",
                        help="change nothing, fail if a file would change")
    parser.add_argument("--lasr", default="/opt/lasr",
                        help="lasR's source and library (default: the image's)")
    args = parser.parse_args()

    made = files(Path(args.lasr))
    status = 0
    for name, content in made.items():
        path = OUTPUT / name
        shown = path.relative_to(ROOT)
        if not args.check:
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(content)
            print(f"{shown} written: {len(content)} bytes")
        elif not path.exists() or path.read_bytes() != content:
            print(f"{shown} would change", file=sys.stderr)
            status = 1
        else:
            print(f"{shown} up to date")
    return status


if __name__ == "__main__":
    sys.exit(main())
