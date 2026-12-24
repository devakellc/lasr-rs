"""A raster as R source for tests.R: raster.py file out.R"""
import sys

from osgeo import gdal

gdal.UseExceptions()
d = gdal.Open(sys.argv[1])
g, w, h, n = d.GetGeoTransform(), d.RasterXSize, d.RasterYSize, d.RasterCount
values, names = [], []
for i in range(1, n + 1):
    b = d.GetRasterBand(i)
    names.append(b.GetDescription())
    nodata = b.GetNoDataValue()
    values += ["NA" if v == nodata or v != v else repr(float(v)) for v in b.ReadAsArray().ravel()]
text = lambda v: "c(" + ",".join(v) + ")"
quoted = lambda s: '"' + s.replace('"', '\\"') + '"'
with open(sys.argv[2], "w") as out:
    out.write(f'new("SpatRaster", file = {quoted(sys.argv[1])}, names = {text(map(quoted, names))}, dim = c({h}, {w}, {n}), '
              f"values = matrix(as.numeric({text(values)}), ncol = {n}, dimnames = list(NULL, {text(map(quoted, names))})), "
              f"ext = c({g[0]}, {g[0] + w * g[1]}, {g[3] + h * g[5]}, {g[3]}), res = c({g[1]}, {-g[5]}))\n")
