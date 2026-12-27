#!/usr/bin/env python3
"""Writes tests/golden/cog/gdal.json: what GDAL finds in the Cloud Optimized
GeoTIFF files of lasrust (spec IO-60; plan P5a-2).

Run inside the reference image, through run.sh:

    tools/reference/run.sh cog            # write the JSON file
    tools/reference/run.sh cog --check    # fail if it would change

The files are in target/cog, where a test of lasrust-io writes them
(crates/lasrust-io/tests/geotiff/cog.rs, which says how), and one of lasrust-engine
those that the stage `write_cog` writes in runs, whose names begin with `run_`
(crates/lasrust-engine/tests/rasters/cog.rs). They are not kept, but their digests
are, which these tests compare. A name is that of the raster, a dot and the
resampling method. For each file:

- `messages`: the errors and warnings of GDAL's own script for these files,
  validate_cloud_optimized_geotiff, which also looks at the bytes around each
  tile, and every message of GDAL;
- `sha256` of the file, `size` in rows and columns, `big` for a BigTIFF, and what
  GDAL says of the layout, the compression and the interleaving;
- `bands`: the name and the SHA-256 of the cells as little-endian f32, row by row
  from the north;
- `overviews`: the size of each, and for each band the number of cells that have a
  value, of those that GDAL gave the number next to -9999, that are `nan` for
  GDAL, and of those that are `unequal`, bit for bit, to those of the overview that
  the COG driver of GDAL makes of the same raster with the options of lasR
  (`Raster::to_cog`). The sizes and the number of the overviews are those of the
  driver, or the file has a message.

The digests of the cells of `big`, a BigTIFF of 38,400 by 25,600, are left out.
"""

import argparse
import hashlib
import json
import sys
import tempfile
from pathlib import Path

import numpy as np
from osgeo import gdal
from osgeo_utils.samples import validate_cloud_optimized_geotiff as cog

ROOT = Path(__file__).resolve().parents[2]
FILES = ROOT / "target" / "cog"
OUTPUT = ROOT / "tests" / "golden" / "cog" / "gdal.json"
# As lasR makes them, src/LASRcore/Raster.cpp.
OPTIONS = ["COMPRESS=ZSTD", "LEVEL=9", "PREDICTOR=YES", "BIGTIFF=IF_SAFER"]


def digest(values) -> str:
    return hashlib.sha256(values.astype("<f4").tobytes()).hexdigest()


def overviews(ds) -> list:
    band = ds.GetRasterBand(1)
    return [(band.GetOverview(i).YSize, band.GetOverview(i).XSize)
            for i in range(band.GetOverviewCount())]


def compared(ds, theirs) -> list:
    out = []
    for i, size in enumerate(overviews(ds)):
        bands = []
        for b in range(1, ds.RasterCount + 1):
            ours = ds.GetRasterBand(b).GetOverview(i)
            assert ours.GetNoDataValue() == -9999, "an overview without no-data"
            ours = ours.ReadAsArray()
            made = theirs.GetRasterBand(b).GetOverview(i).ReadAsArray()
            unequal = ours.view("u4") != made.view("u4")
            nan = np.isnan(made)
            replaced = made == np.nextafter(np.float32(-9999), np.float32(-1e9))
            bands.append({"valid": int(np.count_nonzero(ours != -9999)),
                          "replaced": int(np.count_nonzero(replaced)),
                          "nan": int(np.count_nonzero(nan)),
                          "unequal": int(np.count_nonzero(unequal & ~nan)),
                          "unequal_nan": int(np.count_nonzero(unequal & nan))})
        out.append({"size": list(size), "bands": bands})
    return out


def found(path: Path, tmp: Path) -> dict:
    method = path.name.split(".")[1]
    messages = []
    gdal.PushErrorHandler(lambda _, number, text: messages.append(f"{number}: {text}"))
    try:
        warnings, errors, _ = cog.validate(str(path), full_check=True)
        messages += warnings + errors
        ds = gdal.Open(str(path))
        structure = ds.GetMetadata("IMAGE_STRUCTURE")
        big = path.open("rb").read(4)[2] == 43
        out = {
            "sha256": hashlib.sha256(path.read_bytes()).hexdigest(),
            "size": [ds.RasterYSize, ds.RasterXSize],
            "big": big,
            "layout": structure.get("LAYOUT"),
            "compression": structure.get("COMPRESSION"),
            "interleave": structure.get("INTERLEAVE"),
        }
        if not big:
            out["bands"] = [{
                "name": ds.GetRasterBand(b).GetDescription(),
                "sha256": digest(ds.GetRasterBand(b).ReadAsArray()),
            } for b in range(1, ds.RasterCount + 1)]
        copy = str(tmp / "theirs.tif")
        theirs = gdal.GetDriverByName("COG").CreateCopy(
            copy, ds, False,
            [*OPTIONS, f"RESAMPLING={method.upper()}", "OVERVIEWS=IGNORE_EXISTING"])
        theirs = None
        theirs = gdal.Open(copy)
        if overviews(ds) != overviews(theirs):
            messages.append(f"overviews of {overviews(ds)}, of GDAL {overviews(theirs)}")
        else:
            out["overviews"] = compared(ds, theirs)
        theirs = None
        gdal.Unlink(copy)
    finally:
        gdal.PopErrorHandler()
    return {"messages": messages, **out}


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--check", action="store_true",
                        help="change nothing, fail if the file would change")
    args = parser.parse_args()
    paths = sorted(FILES.glob("*.tif"))
    if not paths:
        print(f"no files in {FILES}: see the head of this script", file=sys.stderr)
        return 1
    with tempfile.TemporaryDirectory() as tmp:
        files = {path.name: found(path, Path(tmp)) for path in paths}
    text = json.dumps({"gdal": gdal.VersionInfo("RELEASE_NAME"), "files": files},
                      indent=1, ensure_ascii=False) + "\n"
    if args.check:
        if OUTPUT.read_text(encoding="utf-8") != text:
            print(f"{OUTPUT} would change", file=sys.stderr)
            return 1
        return 0
    OUTPUT.write_text(text, encoding="utf-8")
    return 0


if __name__ == "__main__":
    sys.exit(main())
