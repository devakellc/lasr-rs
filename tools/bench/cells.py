#!/usr/bin/env python3
"""Compares two rasters cell by cell, in the image of tools/reference, whose GDAL
reads both: for tools/bench/whole.py.

    python3 cells.py OURS LASR [TILE ...]

The line CHECK says whether they lie at the same place, how many cells each has with
a value, how many have one in one raster alone, how many differ by more than a part in
100,000, as the tests of the corpus allow, how many by more than 1 mm, which the exit
of phase 3 counts for a DTM, and by how much at most; the bytes of each file; and the
seconds of CPU that GDAL takes to write the cells of OURS as each of the two files is
compressed, the median of three: lasr-rs writes Deflate, level 6, and lasR ZSTD, level 9.

With the tiles of a `max` raster made file by file it also says how many of the cells
that differ, by either measure, V21 of the specification does not explain. lasR moves a
point on the south or the east edge of a file, when that is a line of the grid, into the
last row or column of the file. So beside such an edge, and nowhere else, lasR's value
may be the higher one before the line and the lower one behind it. This goes by place and
by sign, not by size: a fault of lasr-rs there with the same sign would pass, so that the
rows beside an edge are to be held against the points themselves.
"""

import os
import struct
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


def box(path: str) -> tuple:
    """The least and the greatest X, then Y, of the header of a LAS or LAZ file."""
    with open(path, "rb") as file:
        most_x, least_x, most_y, least_y = struct.unpack("<4d", file.read(211)[179:])
    return least_x, most_x, least_y, most_y


def by_v21(apart: numpy.ndarray, at: tuple, boxes: list) -> numpy.ndarray:
    """Which cells may differ so, `apart` being ours less lasR's, by the edges of the files."""
    may = numpy.zeros(apart.shape, dtype=bool)
    rows, columns = apart.shape
    for west, east, south, north in boxes:
        left, right = (west - at[0]) / at[1], (east - at[0]) / at[1]
        top, bottom = (north - at[3]) / at[5], (south - at[3]) / at[5]
        # The rows and columns of the file; a point on its edge lies in the next one.
        across = slice(max(int(numpy.floor(left)), 0), int(numpy.floor(right)) + 1)
        down = slice(max(int(numpy.floor(top)), 0), int(numpy.floor(bottom)) + 1)
        line = round(bottom)
        if abs(bottom - line) < 1e-6 and 0 < line < rows:
            may[line - 1, across] |= apart[line - 1, across] < 0
            may[line, across] |= apart[line, across] > 0
        line = round(right)
        if abs(right - line) < 1e-6 and 0 < line < columns:
            may[down, line - 1] |= apart[down, line - 1] < 0
            may[down, line] |= apart[down, line] > 0
    return may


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
        if tiles := sys.argv[3:]:
            less = numpy.where(both, ours - lasr, 0)
            off = both & ((abs(less) > 1e-5 * abs(lasr)) | (abs(less) > 1e-3))
            fields["not_by_v21"] = (off & ~by_v21(less, at, [box(tile) for tile in tiles])).sum()
    fields |= {"bytes": ",".join(str(os.path.getsize(path)) for path in sys.argv[1:3])}
    fields["deflate_cpu_s"] = round(to_write(sys.argv[1], sys.argv[1], "ZLEVEL=6"), 4)
    fields["zstd_cpu_s"] = round(to_write(sys.argv[1], sys.argv[2], "ZSTD_LEVEL=9"), 4)
    print("CHECK", *(f"{name}={value}" for name, value in fields.items()))


if __name__ == "__main__":
    main()
