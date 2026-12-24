#!/usr/bin/env python3
"""Writes tests/golden/transform_with: rasters with holes, and what lasR's
`transform_with` them stores for each point of tests/data/heights/topography.laz
(spec ST-13), beside what a plain look at every cell gives.

Run inside the reference image, through run.sh:

    tools/reference/run.sh transform_with            # write the files
    tools/reference/run.sh transform_with --check    # fail if one would change

`<raster>.tif` is written by GDAL, on multiples of its resolution, since lasR
reads others beside their place (V298):

- `holes`: cells of 2.5 m over the middle of the points, some without data, one
  by one and in blocks, some that hold a NaN or an infinity;
- `sparse`: cells of 10 m of which few have a value, so that most points take
  the nearest.

A line of `stored.txt` is a run and what it stored:

    <raster> <operator> <attribute> <bilinear> <kept> <lasr> <plain> <points>

`<kept>` is the number of points that lasR writes. `<lasr>` and `<plain>` are the
SHA-256 of the numbers of the attribute as they are stored, little-endian, in the
order of the points: `Z` and `HAG` as i32, `height` as f64. `<plain>` is that of
numpy, which looks at every cell that GDAL reads, and takes of equally near ones
that of the smaller X, then Y (D287). `<points>` are those where the two differ,
separated by commas, or `-`.
"""

import argparse
import hashlib
import json
import struct
import subprocess
import sys
import tempfile
from pathlib import Path

import numpy as np
from osgeo import gdal, osr

gdal.UseExceptions()
np.seterr(invalid="ignore")  # Infinities between centres.
ROOT = Path(__file__).resolve().parents[2]
OUTPUT = ROOT / "tests" / "golden" / "transform_with"
POINTS = ROOT / "tests" / "data" / "heights" / "topography.laz"
NODATA = -9999.0

RASTERS = {"holes": (2.5, 273400.0, 5274600.0, 72, 80),
           "sparse": (10.0, 273350.0, 5274650.0, 29, 30)}
RUNS = [(raster, operator, attribute, bilinear)
        for raster in RASTERS
        for operator, attribute in (("-", "Z"), ("+", "Z"), ("-", "HAG"), ("=", "HAG"),
                                    ("=", "height"))
        for bilinear in (True, False)]


def cells(name: str):
    """Heights that are no round numbers, and the cells without one."""
    _, _, _, ncols, nrows = RASTERS[name]
    row, col = np.mgrid[0:nrows, 0:ncols]
    out = (800 + 9 * np.sin(row * 0.31) * np.cos(col * 0.17) + col / 7).astype(np.float32)
    mixed = (row * 7919 + col * 104729 + row * col * 31) % 1009
    if name == "sparse":
        out[mixed > 40] = NODATA
        return out
    out[mixed < 60] = NODATA
    out[mixed > 990] = np.nan
    out[mixed > 1002] = np.inf
    out[mixed > 1005] = -np.inf
    out[20:34, 10:22] = NODATA
    out[50:52, :] = NODATA
    out[:, 70:] = np.nan
    return out


def write(name: str, path: Path):
    size, west, north, ncols, nrows = RASTERS[name]
    file = gdal.GetDriverByName("GTiff").Create(
        str(path), ncols, nrows, 1, gdal.GDT_Float32, ["COMPRESS=DEFLATE", "PREDICTOR=3"])
    file.SetGeoTransform((west, size, 0.0, north, 0.0, -size))
    crs = osr.SpatialReference()
    crs.ImportFromEPSG(2949)
    file.SetProjection(crs.ExportToWkt())
    band = file.GetRasterBand(1)
    band.SetNoDataValue(NODATA)
    band.WriteArray(cells(name))
    band = None
    file = None


def read(path: Path) -> dict:
    """The coordinates of an uncompressed file, and its extra bytes."""
    las = path.read_bytes()
    start, = struct.unpack_from("<I", las, 96)
    form, size, count = struct.unpack_from("<BHI", las, 104)
    assert form == 0, form
    scales = struct.unpack_from("<6d", las, 131)
    records = np.frombuffer(las, np.uint8, size * count, start).reshape(count, size)
    stored = records[:, :12].copy().view("<i4")
    places = [scales[3 + i] + scales[i] * stored[:, i] for i in range(3)]
    return {"X": places[0], "Y": places[1], "Z": places[2], "stored": stored[:, 2],
            "extra": records[:, 20:].copy(), "scales": scales}


def stage(algoname: str, **more) -> dict:
    return {"algoname": algoname, "filter": [""], "output": "", "uid": algoname, **more}


def lasr(work: Path, raster: Path, operator: str, attribute: str, bilinear: bool) -> dict:
    out = work / "out.las"
    out.unlink(missing_ok=True)
    stages = [
        stage("build_catalog", buffer=0.0, chunk=0.0, files=[str(POINTS)],
              independent_files=False),
        stage("reader")]
    if raster is not None:
        if attribute != "Z":
            kind = {"HAG": "int", "height": "double"}[attribute]
            stages.append(stage("add_attribute", data_type=kind, description="", name=attribute,
                                offset=0.0, scale=1.0))
        stages += [
            stage("load_raster", file=str(raster), band=1),
            stage("transform_with", connect="load_raster", operator=operator, bilinear=bilinear,
                  store_in_attribute="" if attribute == "Z" else attribute)]
    stages.append(stage("write_las", keep_buffer=False, output=str(out)))
    pipeline = {
        "pipeline": stages,
        "processing": {
            "buffer": 0.0, "chunk": 0.0, "independent_files": False, "log_file": "",
            "ncores": [1, 0], "profile_file": "", "progress": False,
            "progress_file": "", "strategy": "sequential", "verbose": False}}
    (work / "pipeline.json").write_text(json.dumps(pipeline), "utf-8")
    subprocess.run(["lasr-run", str(work / "pipeline.json"), "-o", str(work / "result.json")],
                   check=True, stdout=subprocess.DEVNULL)
    return read(out)


def nearest(x, y, centres, values):
    """The value of the nearest centre, those of the smaller x, then y, first."""
    order = np.lexsort((centres[:, 1], centres[:, 0]))
    centres, values = centres[order], values[order]
    found = np.empty(len(x))
    for first in range(0, len(x), 256):
        part = slice(first, first + 256)
        dx = centres[None, :, 0] - x[part, None]
        dy = centres[None, :, 1] - y[part, None]
        # The first of the least.
        found[part] = values[np.argmin(dx * dx + dy * dy, axis=1)]
    return found


def plain(raster: Path, x, y, bilinear: bool):
    file = gdal.Open(str(raster))
    west, size, _, north, _, _ = file.GetGeoTransform()
    all_cells = file.GetRasterBand(1).ReadAsArray().astype(np.float64)
    nrows, ncols = all_cells.shape
    # An infinity counts between centres, and what comes of it is no value.
    has = ~np.isnan(all_cells) & (all_cells != NODATA)
    finite = has & np.isfinite(all_cells)
    # With a rim of cells without data.
    wide = np.zeros((nrows + 2, ncols + 2))
    wide[1:-1, 1:-1] = np.where(has, all_cells, 0.0)
    known = np.zeros(wide.shape)
    known[1:-1, 1:-1] = has
    # A place on the last lines belongs to the last cells.
    across, down = (x - west) / size, (north - y) / size
    is_in = (across >= 0) & (across <= ncols) & (down >= 0) & (down <= nrows)
    value = np.full(len(x), np.nan)
    if bilinear:
        col, row = np.floor(across - 0.5), np.floor(down - 0.5)
        right, below = across - 0.5 - col, down - 0.5 - row
        total, weights = np.zeros(len(x)), np.zeros(len(x))
        for i, of_row in enumerate((1 - below, below)):
            for j, of_col in enumerate((1 - right, right)):
                at = (np.clip(row + i + 1, 0, nrows + 1).astype(int),
                      np.clip(col + j + 1, 0, ncols + 1).astype(int))
                weight = of_col * of_row * known[at]
                total += wide[at] * weight
                weights += weight
        # Also beside the raster, which is like a cell without data.
        some = weights > 0
        value[some] = (total[some] / weights[some]).astype(np.float32)
    else:
        col = np.clip(np.floor(across), 0, ncols - 1).astype(int)
        row = np.clip(np.floor(down), 0, nrows - 1).astype(int)
        some = is_in & has[row, col]
        value[some] = all_cells[row, col][some]
    missing = ~np.isfinite(value)
    at = np.argwhere(finite)
    centres = np.column_stack([west + (at[:, 1] + 0.5) * size, north - (at[:, 0] + 0.5) * size])
    value[missing] = nearest(x[missing], y[missing], centres, all_cells[finite])
    print(f"  {int(missing.sum())} points take the nearest cell", file=sys.stderr)
    return value


def line(work: Path, before: dict, run: tuple) -> str:
    raster, operator, attribute, bilinear = run
    path = OUTPUT / f"{raster}.tif"
    after = lasr(work, path, operator, attribute, bilinear)
    value = plain(path, before["X"], before["Y"], bilinear)
    value = {"-": before["Z"] - value, "+": before["Z"] + value, "=": value}[operator]
    if attribute == "height":
        ours, theirs = value.astype("<f8"), after["extra"].view("<f8")[:, 0]
    else:
        scale, offset = before["scales"][2], before["scales"][5]
        # HAG has the scale of Z, and no offset.
        ours = (value - (offset if attribute == "Z" else 0.0)) / scale
        ours = (np.floor(np.abs(ours) + 0.5) * np.sign(ours)).astype("<i4")
        theirs = after["stored"] if attribute == "Z" else after["extra"].view("<i4")[:, 0]
    assert len(ours) == len(theirs)
    differ = np.flatnonzero(ours != theirs)
    digests = [hashlib.sha256(np.ascontiguousarray(a).tobytes()).hexdigest()
               for a in (theirs, ours)]
    print(" ".join(map(str, run)), len(theirs), "points,", len(differ), "differ", file=sys.stderr)
    for at in differ[:5]:
        print("  ", at, before["X"][at], before["Y"][at], theirs[at], ours[at], file=sys.stderr)
    differ = ",".join(map(str, differ)) or "-"
    return " ".join([raster, operator, attribute, str(bilinear).lower(), str(len(theirs)),
                     *digests, differ])


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--check", action="store_true",
                        help="change nothing, fail if a file would change")
    args = parser.parse_args()
    changed = False
    with tempfile.TemporaryDirectory() as tmp:
        work = Path(tmp)

        def keep(path: Path, data: bytes, same: bool):
            nonlocal changed
            if args.check:
                changed |= not same
                print(f"{path.relative_to(ROOT)} {'up to date' if same else 'would change'}")
            else:
                path.write_bytes(data)
                print(f"{path.relative_to(ROOT)} written, {len(data)} bytes")

        for name in RASTERS:
            path = OUTPUT / f"{name}.tif"
            write(name, work / path.name)
            data = (work / path.name).read_bytes()
            keep(path, data, path.exists() and path.read_bytes() == data)
        before = lasr(work, None, "", "", False)
        text = ["# What transform_with stores, made by tools/reference/transform_with.py."]
        text += [line(work, before, run) for run in RUNS]
        data = ("\n".join(text) + "\n").encode()
        path = OUTPUT / "stored.txt"
        keep(path, data, path.exists() and path.read_bytes() == data)
    return int(changed)


if __name__ == "__main__":
    sys.exit(main())
