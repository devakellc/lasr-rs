# set_crs with an EPSG code, then write_las and summarise.
#
# Covers: set_crs by code (DM-37), the CRS records of a written file (V25)
# Golden: yes
# Shows: only a WKT record is written, no GeoTIFF keys, and the global
# encoding of the LAS 1.2 file has the WKT bit set (IO-26, V25)
# Deviations: V30: crs.wkt of the summary, which lasR makes with GDAL from the
# EPSG code; OQ-19: the CRS records of the written file, a GDAL WKT record in
# lasR; OQ-18: bit 4 of the global encoding of the written LAS 1.2 file
pipeline <- reader() + set_crs(2949) + write_las(out("example_2949.las")) +
  summarise()
on <- fixture("lasr", "nocrs.las")
with <- list(ncores = sequential())
