# set_crs with an EPSG code, then write_las and summarise.
#
# Covers: set_crs by code (DM-37), the CRS records of a written file (V25)
# Golden: yes
# Shows: only a WKT record is written, no GeoTIFF keys, and the global
# encoding of the LAS 1.2 file has the WKT bit set (IO-26, V25)
pipeline <- reader() + set_crs(2949) + write_las(out("example_2949.las")) +
  summarise()
on <- fixture("lasr", "nocrs.las")
with <- list(ncores = sequential())
