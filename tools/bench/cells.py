#!/usr/bin/env python3
"""Compares two rasters cell by cell, in the image of tools/reference, whose GDAL
reads both: for tools/bench/whole.py.

    python3 cells.py OURS LASR

The line CHECK says whether they lie at the same place, how many cells each has with
a value, how many have one in one raster alone, and how many differ by more than a
part in 100,000, as the tests of the corpus allow, and by how much at most.
"""

import sys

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


def main() -> None:
    (at, bands, ours, known), (there, others, lasr, theirs) = map(read, sys.argv[1:3])
    same = at == there and bands == others and ours.shape == lasr.shape
    fields = {"same_place": "yes" if same else "no", "ours": known.sum(), "lasr": theirs.sum()}
    if same:
        both = known & theirs
        apart = numpy.abs(ours - lasr)[both]
        fields |= {"alone": (known != theirs).sum(),
                   "differ": (apart > 1e-5 * numpy.abs(lasr[both])).sum(),
                   "most": apart.max(initial=0)}
    print("CHECK", *(f"{name}={value}" for name, value in fields.items()))


if __name__ == "__main__":
    main()
