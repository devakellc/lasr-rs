#!/usr/bin/env python3
"""Compares two rasters cell by cell, in the image of tools/reference, whose GDAL
reads both: for tools/bench/whole.py.

    python3 cells.py OURS LASR

The line CHECK says whether they lie at the same place, how many cells each has with
a value, how many have one in one raster alone, how many differ by more than a part in
100,000, as the tests of the corpus allow, how many by more than 1 mm, which the exit
of phase 3 counts for a DTM, and by how much at most; the bytes of each file; and the
seconds of CPU that GDAL takes to write the cells of OURS as each of the two files is
compressed, the median of three: lasr-rs writes Deflate, level 6, and lasR ZSTD, level 9.
"""

import os
import sys
import time
from statistics import median

import numpy
from osgeo import gdal

gdal.UseExceptions()


def read(path: str) -> tuple:
    raster = gdal.Open(path)
    band = raster.GetRasterBand(1)
    cells = band.ReadAsArray().astype("float64")
    empty = band.GetNoDataValue()
    known = numpy.isfinite(cells)
    if empty is not None:
        known &= cells != empty
    return raster.GetGeoTransform(), raster.RasterCount, cells, known


def to_write(path: str, like: str, level: str) -> float:
    """The CPU time that the cells of one file take to be written as another is."""
    cells = gdal.GetDriverByName("MEM").CreateCopy("", gdal.Open(path))
    raster = gdal.Open(like)
    of = raster.GetMetadata("IMAGE_STRUCTURE")
    width, height = raster.GetRasterBand(1).GetBlockSize()
    options = [f"COMPRESS={of.get('COMPRESSION', 'NONE')}", level, f"PREDICTOR={of.get('PREDICTOR', 1)}"]
    options += ["TILED=YES", f"BLOCKXSIZE={width}"] if width < raster.RasterXSize else []
    options += [f"BLOCKYSIZE={height}"]
    times = []
    for _ in range(3):
        begun = time.process_time()
        gdal.GetDriverByName("GTiff").CreateCopy("/vsimem/written.tif", cells, options=options)
        times.append(time.process_time() - begun)
    return median(times)


def main() -> None:
    (at, bands, ours, known), (there, others, lasr, theirs) = map(read, sys.argv[1:3])
    same = at == there and bands == others and ours.shape == lasr.shape
    fields = {"same_place": "yes" if same else "no", "ours": known.sum(), "lasr": theirs.sum()}
    if same:
        both = known & theirs
        apart = numpy.abs(ours - lasr)[both]
        fields |= {"alone": (known != theirs).sum(),
                   "differ": (apart > 1e-5 * numpy.abs(lasr[both])).sum(),
                   "beyond_1_mm": (apart > 1e-3).sum(), "most": apart.max(initial=0)}
    fields |= {"bytes": ",".join(str(os.path.getsize(path)) for path in sys.argv[1:3])}
    fields["deflate_cpu_s"] = round(to_write(sys.argv[1], sys.argv[1], "ZLEVEL=6"), 4)
    fields["zstd_cpu_s"] = round(to_write(sys.argv[1], sys.argv[2], "ZSTD_LEVEL=9"), 4)
    print("CHECK", *(f"{name}={value}" for name, value in fields.items()))


if __name__ == "__main__":
    main()
