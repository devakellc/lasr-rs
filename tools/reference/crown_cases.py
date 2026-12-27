#!/usr/bin/env python3
"""Writes tests/golden/crowns: the crowns that lasR's `region_growing` grows from
its own seeds (spec FX-33), for the tier 1 test of lasrust-algo.

Run inside the reference image, through run.sh:

    tools/reference/run.sh crowns            # write the directory
    tools/reference/run.sh crowns --check    # fail if a file would change

lasR makes the heights of its two fixtures MixedConifer.las and Megaplot.las, the
highest Z of cells of 1 m, and the seeds, tops of these cells and of the points, in
pipelines on one thread. crown_cases.cpp is compiled with the compiler and the flags R
built lasR with, linked against the lasR.so of the R package in the image, and
grows the crowns with lasR's own class. That this gives what the stage gives in a
pipeline is checked here for every case of the fixtures. The other heights are made
here. The files hold no commit: they change only when lasR's results change.
"""

import argparse
import json
import math
import struct
import subprocess
import sys
import tempfile
from pathlib import Path

import numpy as np
from osgeo import gdal

gdal.UseExceptions()

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent.parent
OUTPUT = ROOT / "tests" / "golden" / "crowns"
DATA = Path("/data/lasr")
NODATA = -9999.0
DEFAULT = (2.0, 0.45, 0.55, 20.0)

# The clouds, and for each the seeds, of the raster (r) or of the points (p), the
# window of the tops and th_tree, th_seed, th_cr and max_cr.
FIXTURES = {
    "MixedConifer": (("r", 5, DEFAULT), ("p", 5, DEFAULT), ("r", 3, DEFAULT),
                     ("p", 10, (5.0, 0.7, 0.3, 40.0)),
                     ("r", 10, (2.0, 0.2, 0.9, 7.0))),
    "Megaplot": (("r", 5, DEFAULT), ("p", 5, DEFAULT)),
}


def random(seed: int):
    """Numbers from 0 to 1 that no version of Python changes."""
    state = seed
    while True:
        state = (state * 6364136223846793005 + 1442695040888963407) % 2**64
        yield (state >> 40) / 2**24


def made(seed: int) -> tuple:
    """Crowns on slopes, noise, or steps that make many equal heights, with gaps, and
    seeds beside the centres of their cells whose height is not that of the cell: no two
    in a cell, and none without data (V389, V440)."""
    r = random(seed)
    ncols, nrows = 12 + int(next(r) * 30), 12 + int(next(r) * 30)
    res = (1.0, 0.5, 2.0)[seed % 3]
    west, north = (0.0, 481260.0)[seed % 2], 3813000.0
    kind, gaps = seed % 4, (0, 0.03, 0.3)[int(next(r) * 3)]
    cells = []
    for row in range(nrows):
        for col in range(ncols):
            noise = next(r)
            wave = 2 + math.sin(row / 2.3) + math.cos(col / 2.9)
            value = (20 * noise, 6 * wave + noise, float(int(12 * noise)),
                     15 + 9 * noise - 6 * (noise > 0.8))[kind]
            cells.append(NODATA if next(r) < gaps else round(value, 2))
    seeds = {}
    for _ in range(3 + int(next(r) * 40)):
        row, col = int(next(r) * nrows), int(next(r) * ncols)
        dx, dy, up = (round(next(r) * 0.9 - 0.45, 2) for _ in range(3))
        height = cells[row * ncols + col]
        if height != NODATA:
            seeds.setdefault((row, col), (
                west + (col + 0.5 + dx * (seed % 5 > 1)) * res,
                north - (row + 0.5 + dy * (seed % 5 > 1)) * res,
                height + 5 * up * (seed % 5 > 2)))
    parameters = [DEFAULT, (0.0, 0.0, 0.0, 10.0 * res), (-5.0, 0.9, 0.95, 1000.0),
                  (4.0, 1.0, 0.5, 6.0 * res), (2.0, 0.3, 1.1, 7.7 * res)]
    seeds = list(seeds.values())
    return (ncols, nrows, west, north, res), cells, [(p, seeds) for p in parameters]


def run(cloud: Path, stages: list, work: Path) -> None:
    pipeline = work / "pipeline.json"
    pipeline.write_text(json.dumps({
        "processing": {"ncores": [1, 0], "progress": False, "verbose": False},
        "pipeline": [
            {"algoname": "build_catalog", "uid": "catalog", "files": [str(cloud)],
             "buffer": 0, "chunk": 0, "type": "files", "output": "", "filter": ""},
            {"algoname": "reader", "uid": "reader", "filter": [""], "output": ""},
            *stages]}), "utf-8")
    done = subprocess.run(["lasr-run", str(pipeline), "-o", str(work / "result.json")],
                          capture_output=True, text=True)
    if done.returncode:
        raise SystemExit(done.stdout + done.stderr)


def cells_of(path: Path) -> tuple:
    raster = gdal.Open(str(path))
    west, res, _, north, _, _ = raster.GetGeoTransform()
    band = raster.GetRasterBand(1).ReadAsArray()
    return (raster.RasterXSize, raster.RasterYSize, west, north, res), band


def packed(grid: tuple, cells: list) -> bytes:
    return struct.pack("<2i3d", *grid) + struct.pack(f"<{len(cells)}f", *cells)


def output_of(exe: Path, given: bytes, *arguments: str) -> bytes:
    return subprocess.run([str(exe), *arguments], input=given, check=True,
                          stdout=subprocess.PIPE).stdout


def of_fixture(name: str, cases: tuple, work: Path) -> tuple:
    """The heights, the cases, and the crowns of the stage in a pipeline."""
    out, crowns = [], []
    for source, window, parameters in cases:
        paths = [work / f"{name}-{kind}" for kind in ("z.tif", "tops.geojson", "crowns.tif")]
        for path in paths:
            path.unlink(missing_ok=True)
        keys = dict(zip(("th_tree", "th_seed", "th_cr", "max_cr"), parameters))
        run(DATA / f"{name}.las", [
            {"algoname": "rasterize", "uid": "z", "res": 1, "window": 1, "method": ["max"],
             "filter": [""], "output": str(paths[0])},
            {"algoname": "local_maximum", "uid": "tops", "ws": window, "min_height": 2,
             "filter": [""], "use_attribute": "Z", "record_attributes": False,
             "store_in_attribute": "", "output": str(paths[1]),
             **({"connect": "z"} if source == "r" else {})},
            {"algoname": "region_growing", "uid": "crowns", "connect1": "z",
             "connect2": "tops", **keys, "output": str(paths[2]), "filter": [""]}], work)
        grid, heights = cells_of(paths[0])
        tops = json.loads(paths[1].read_text("utf-8"))["features"]
        tops = {t["id"]: t["geometry"]["coordinates"] for t in tops}
        cells = heights.astype("<f4").ravel().tolist()
        if source == "r":
            # All of them, also those that the file does not have (V383).
            found = output_of(work / "cases", packed(grid, cells) + struct.pack("<d", window),
                              "tops")
            found = np.frombuffer(found, "<f8").reshape(-1, 3).round(3).tolist()
            if any(found[number] != place for number, place in tops.items()):
                raise SystemExit(f"{name}: tops that are not those of the stage")
            tops = dict(enumerate(found))
        # Of the points two at one place have one number, which the file has once: the
        # numbers can have gaps, and the places in the list have none.
        numbers = sorted(tops)
        out.append((parameters, [tuple(tops[number]) for number in numbers]))
        labels = {number: place for place, number in enumerate(numbers)}
        _, band = cells_of(paths[2])
        crowns.append([-1 if v == NODATA else labels[int(v)] for v in band.ravel().tolist()])
    return grid, cells, out, crowns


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
    gdal_flags = subprocess.run(["gdal-config", "--cflags", "--libs"], check=True,
                                capture_output=True, text=True).stdout.split()
    # With USING_R, unlike the other programs here: the layout of a stage depends on it.
    subprocess.run([*r_config("CXX"), "-std=c++17", *r_config("CXXFLAGS"),
                    "-DNDEBUG", "-DUSING_GDAL", "-DUSING_R", *r_config("--cppflags"), *include,
                    str(HERE / "crown_cases.cpp"), "-o", str(exe),
                    str(library / "lasR.so"), f"-Wl,-rpath,{library}",
                    "-Wl,-rpath,/usr/lib/R/lib", *gdal_flags, "-lgdal", "-L/usr/lib/R/lib",
                    "-lR"], check=True)


def grown(exe: Path, grid: tuple, cells: list, cases: list) -> list:
    given = packed(grid, cells) + struct.pack("<i", len(cases))
    for parameters, seeds in cases:
        given += struct.pack("<4di", *parameters, len(seeds))
        given += b"".join(struct.pack("<3d", *seed) for seed in seeds)
    labels = np.frombuffer(output_of(exe, given), "<i4").reshape(len(cases), len(cells))
    return labels.tolist()


def files(lasr: Path, more: int) -> dict:
    index, data = [], b""

    def add(name: str, grid: tuple, cells: list, cases: list, crowns: list) -> None:
        nonlocal data
        index.append(" ".join(["I", name, *(f"{v:g}" if v == int(v) and abs(v) < 1e5
                                            else repr(v) for v in grid)]))
        data += struct.pack(f"<{len(cells)}f", *cells)
        for (parameters, seeds), labels in zip(cases, crowns):
            index.append(" ".join(["C", *(f"{p:g}" for p in parameters), str(len(seeds))]))
            data += b"".join(struct.pack("<3d", *seed) for seed in seeds)
            data += struct.pack(f"<{len(labels)}H", *(v % 65536 for v in labels))

    with tempfile.TemporaryDirectory() as tmp:
        work = Path(tmp)
        build(lasr, work / "cases")
        for name, cases in FIXTURES.items():
            grid, cells, cases, crowns = of_fixture(name, cases, work)
            again = grown(work / "cases", grid, cells, cases)
            for case, (ours, stage) in enumerate(zip(again, crowns)):
                differ = sum(a != b for a, b in zip(ours, stage))
                if differ:
                    raise SystemExit(f"{name}, case {case}: {differ} cells are not those "
                                     "of the stage")
            add(name, grid, cells, cases, crowns)
        for seed in range(more):
            grid, cells, cases = made(seed)
            add(f"made{seed}", grid, cells, cases, grown(work / "cases", grid, cells, cases))
    return {"cases.txt": ("\n".join(index) + "\n").encode(), "cells.bin": data}


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--check", action="store_true",
                        help="change nothing, fail if a file would change")
    parser.add_argument("--lasr", default="/opt/lasr",
                        help="lasR's source and library (default: the image's)")
    parser.add_argument("--made", type=int, default=8,
                        help="how many rasters are made here; more than the default are "
                             "for a comparison that is not kept")
    parser.add_argument("--output", type=Path, default=OUTPUT, help="another directory")
    args = parser.parse_args()

    status = 0
    for name, content in files(Path(args.lasr), args.made).items():
        path = args.output / name
        shown = path.relative_to(ROOT) if path.is_relative_to(ROOT) else path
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
