#!/usr/bin/env python3
"""Writes tests/golden/geotiff/gdal.json: what GDAL reads from the GeoTIFF and
VRT files there, which the writer of lasrust wrote (spec IO-55, IO-56, IO-58;
plan P2b-2).

Run inside the reference image, through run.sh:

    tools/reference/run.sh geotiff            # write the JSON file
    tools/reference/run.sh geotiff --check    # fail if it would change

The files themselves are made by tests of lasrust-io
(crates/lasrust-io/tests/geotiff/files.rs, which says how to write them again);
this script never changes them. GDAL runs with GTIFF_REPORT_COMPD_CS, without
which GDAL 3.8 gives the CRS of keys 3072 and 4096 of revision 1.0 without its
vertical part.
For each file:

- `messages`: every warning and error of GDAL while it opens and reads the file;
- `width`, `height`, `geotransform`, `area_or_point`, `structure` (compression
  and interleaving) and `crs`: the WKT 1 of GDAL and the EPSG codes of the
  whole and of its horizontal and vertical parts, and as `wkt_unasked` the WKT
  that GDAL gives without that option;
- `bands`: name, type, no-data value, size of a tile, the number of cells that are
  not no-data, the row, the column and the value, cut to an integer, of the
  first of them, and the SHA-256 of the
  cells as little-endian f32, row by row from the north;
- `tiles`: the tiles in the file, all bands together.

`vrt.vrt` is read in a directory where the files `vrt_<i>.tif` have the names
that it lists, in its order, which not every file system can hold.
`past_4_gib` is a file of 4.3 GB of which `past_4_gib.head` is the start and
`past_4_gib.<byte>` the last tile, at that byte; between them the file is made
of zeros here, and only that tile is read.

`beside` says what GDAL takes for parts of a raster `a.tif` by their names: the
files that it lists after it made overviews, a mask and statistics of a raster
of ones; what it reads when they lie beside a raster of twos; and which of them
are left when it creates a raster in the place of another.

`vertical_codes` holds the first and the last code of each row of codes that are
vertical CRS of EPSG for GDAL, and the codes of GeoTIFF 1.0 that it reads in key
4096 as others, which a VRT must name instead.
"""

import argparse
import hashlib
import json
import os
import shutil
import struct
import sys
import tempfile
import xml.etree.ElementTree as ElementTree
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import golden  # noqa: E402  (the codes of a CRS)

import numpy as np  # noqa: E402
from osgeo import gdal, osr  # noqa: E402

FILES = golden.GOLDEN / "geotiff"
OUTPUT = FILES / "gdal.json"


def opened(path: Path, read) -> dict:
    """What `read` makes of a dataset, with the messages of GDAL."""
    messages = []
    gdal.PushErrorHandler(lambda _, number, text: messages.append(f"{number}: {text}"))
    try:
        ds = gdal.Open(str(path))
        srs = ds.GetSpatialRef()
        out = {
            "width": ds.RasterXSize,
            "height": ds.RasterYSize,
            "geotransform": list(ds.GetGeoTransform()),
            "area_or_point": ds.GetMetadataItem("AREA_OR_POINT"),
            "structure": {k: v for k, v in ds.GetMetadata("IMAGE_STRUCTURE").items()
                          if k in ("COMPRESSION", "INTERLEAVE", "PREDICTOR")},
            "crs": {"wkt": srs.ExportToWkt() if srs is not None else "",
                    "epsg": golden.epsg_code(srs, None) if srs is not None else None,
                    **golden.horizontal_vertical(srs)},
            **read(ds),
        }
        ds = None
        gdal.SetConfigOption("GTIFF_REPORT_COMPD_CS", None)
        srs = gdal.Open(str(path)).GetSpatialRef()
        out["crs"]["wkt_unasked"] = srs.ExportToWkt() if srs is not None else ""
    finally:
        gdal.SetConfigOption("GTIFF_REPORT_COMPD_CS", "YES")
        gdal.PopErrorHandler()
    return {"messages": messages, **out}


def cells(ds) -> dict:
    bands = []
    tiles = 0
    for i in range(1, ds.RasterCount + 1):
        band = ds.GetRasterBand(i)
        width, height = band.GetBlockSize()
        for y in range((ds.RasterYSize + height - 1) // height):
            for x in range((ds.RasterXSize + width - 1) // width):
                place = band.GetMetadataItem(f"BLOCK_OFFSET_{x}_{y}", "TIFF")
                tiles += place is not None
        values = band.ReadAsArray().astype("<f4")
        valid = np.argwhere(values != band.GetNoDataValue())
        bands.append({
            "name": band.GetDescription(),
            "type": gdal.GetDataTypeName(band.DataType),
            "nodata": band.GetNoDataValue(),
            "block": [width, height],
            "valid": int(len(valid)),
            "first": [*map(int, valid[0]), int(values[tuple(valid[0])])]
            if len(valid) and np.isfinite(values[tuple(valid[0])]) else None,
            "sha256": hashlib.sha256(values.tobytes()).hexdigest(),
        })
    return {"bands": bands, "tiles": tiles}


def last_tile(ds) -> dict:
    band = ds.GetRasterBand(1)
    values = band.ReadAsArray(ds.RasterXSize - 512, ds.RasterYSize - 512, 512, 512)
    counts = np.arange(512 * 512, dtype=np.float32).reshape(512, 512)
    return {"last_tile_counts_its_cells": bool(np.array_equal(values, counts))}


def vrt(tmp: Path) -> dict:
    text = (FILES / "vrt.vrt").read_bytes()
    work = tmp / "vrt"
    work.mkdir()
    (work / "vrt.vrt").write_bytes(text)
    band = ElementTree.fromstring(text).find("VRTRasterBand")
    for i, source in enumerate(band.iter("SourceFilename")):
        # Below the directory, whatever it starts with.
        target = work / os.path.normpath("./" + source.text)
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(FILES / f"vrt_{i}.tif", target)
    return opened(work / "vrt.vrt", cells)


def past_4_gib(tmp: Path) -> dict:
    [tail] = [p for p in FILES.glob("past_4_gib.*") if p.suffix != ".head"]
    path = tmp / "past_4_gib.tif"
    with path.open("wb") as f:
        f.write((FILES / "past_4_gib.head").read_bytes())
        f.seek(int(tail.suffix[1:]))
        f.write(tail.read_bytes())
    found = opened(path, last_tile)
    found["bytes"] = path.stat().st_size
    path.unlink()
    return found


def beside(tmp: Path) -> dict:
    work = tmp / "beside"
    work.mkdir()
    path = work / "a.tif"

    def create(value: float) -> None:
        ds = gdal.GetDriverByName("GTiff").Create(
            str(path), 1024, 1024, 1, gdal.GDT_Float32, ["TILED=YES"])
        ds.GetRasterBand(1).Fill(value)
        ds = None

    create(1)
    gdal.SetConfigOption("GDAL_TIFF_INTERNAL_MASK", "NO")
    ds = gdal.Open(str(path))
    ds.GetRasterBand(1).ComputeStatistics(False)
    ds.BuildOverviews("NEAREST", [2])
    ds.CreateMaskBand(gdal.GMF_PER_DATASET)
    ds.GetRasterBand(1).GetMaskBand().Fill(0)
    ds = None
    ds = gdal.Open(str(path))
    listed = [Path(p).name for p in ds.GetFileList()[1:]]
    ds = None
    old = {name: (work / name).read_bytes() for name in listed}
    create(2)
    left = sorted(p.name for p in work.iterdir() if p != path)
    for name, data in old.items():
        (work / name).write_bytes(data)
    ds = gdal.Open(str(path))
    band = ds.GetRasterBand(1)
    read = {
        "cell": int(band.ReadAsArray(0, 0, 1, 1)[0, 0]),
        "overview": int(band.GetOverview(0).ReadAsArray(0, 0, 1, 1)[0, 0]),
        "mask": int(band.GetMaskBand().ReadAsArray(0, 0, 1, 1)[0, 0]),
        "maximum": int(band.GetStatistics(False, False)[1]),
    }
    order = [".xml", ".ovr", ".msk"]
    return {"listed": sorted(listed, key=lambda name: order.index(name[-4:])),
            "read_with_those_of_an_old_raster": read, "left_by_create": left}


def vertical_codes(tmp: Path) -> dict:
    rows = []
    # Most codes are none, which is no error here.
    osr.DontUseExceptions()
    gdal.PushErrorHandler("CPLQuietErrorHandler")
    for code in range(1, 32767):
        srs = osr.SpatialReference()
        if srs.ImportFromEPSG(code) == 0 and srs.IsVertical() and not srs.IsCompound():
            if rows and rows[-1][1] + 1 == code:
                rows[-1][1] = code
            else:
                rows.append([code, code])
    # The file of keys 3072 and 4096 with other codes in the second.
    data = (FILES / "crs_keys_old_vertical.tif").read_bytes()
    key = struct.pack("<4H", 4096, 0, 1, 5103)
    assert data.count(key) == 1
    path = tmp / "old.tif"
    old = []
    for code in range(5001, 5200):
        path.write_bytes(data.replace(key, struct.pack("<4H", 4096, 0, 1, code)))
        # None for two codes, which GDAL then finds no CRS for.
        srs = gdal.Open(str(path)).GetSpatialRef()
        today = srs.GetAuthorityCode("VERT_CS") if srs is not None else None
        if today is not None and int(today) != code:
            old.append([code, int(today)])
    gdal.PopErrorHandler()
    osr.UseExceptions()
    return {"epsg": rows, "geotiff_1_0": old}


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--check", action="store_true",
                        help="change nothing, fail if the file would change")
    args = parser.parse_args()
    gdal.SetConfigOption("GTIFF_REPORT_COMPD_CS", "YES")
    # So that reading leaves no .aux.xml, and none of another reading counts.
    names = sorted(p.name for p in FILES.glob("*.tif"))
    with tempfile.TemporaryDirectory() as tmp:
        tmp = Path(tmp)
        found = {}
        for name in names:
            found[name] = opened(FILES / name, cells)
        found["vrt.vrt"] = vrt(tmp)
        found["past_4_gib"] = past_4_gib(tmp)
        companions = beside(tmp)
        codes = vertical_codes(tmp)
    made = json.dumps({
        "comment": "Written by tools/reference/geotiff.py. Do not edit.",
        "tools": {"gdal": gdal.VersionInfo("RELEASE_NAME")},
        "files": found,
        "beside": companions,
        "vertical_codes": "CODES",
    }, indent=2) + "\n"
    # On one line, for they are many.
    made = made.replace('"CODES"', json.dumps(codes))
    if args.check:
        if not OUTPUT.exists() or OUTPUT.read_text("utf-8") != made:
            print("tests/golden/geotiff/gdal.json would change", file=sys.stderr)
            return 1
        print(f"tests/golden/geotiff up to date: {len(found)} files")
        return 0
    OUTPUT.write_text(made, "utf-8")
    print(f"tests/golden/geotiff written: {len(found)} files")
    return 0


if __name__ == "__main__":
    sys.exit(main())
