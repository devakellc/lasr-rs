# set_crs with an EPSG code, then write_las and summarise.
#
# Covers: set_crs by code (DM-37), the CRS records of a written file (V25)
# Golden: yes
# Shows: only a WKT record is written, no GeoTIFF keys, and the global
# encoding of the LAS 1.2 file has the WKT bit set (IO-26, V25)
# Deviations: V25, V30: the CRS records of the written file: GDAL's WKT
# record in lasR, GeoTIFF keys holding 2949 in lasr-rs (DM-40, IO-26), and
# with them bit 4 of the global encoding, the number of records and the
# offset to the point data [example_2949.las#records,
# example_2949.las#header:global_encoding,
# example_2949.las#header:number_of_vlrs,
# example_2949.las#header:offset_to_point_data]
pipeline <- reader() + set_crs(2949) + write_las(out("example_2949.las")) +
  summarise()
on <- fixture("lasr", "nocrs.las")
with <- list(ncores = sequential())
