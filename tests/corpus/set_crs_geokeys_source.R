# set_crs with a code on Example.las, whose CRS is in GeoTIFF keys (26917),
# then write_las.
#
# Covers: set_crs on a source with GeoTIFF keys (DM-37, IO-26)
# Golden: yes
# Shows: the GeoTIFF keys of the source (26917) are kept beside the new WKT
# (2949): the file carries two CRS (V37)
# Deviations: V37: the GeoTIFF keys of the source (26917) that lasR keeps
# beside the new WKT [example_2949.las#records]; V30: the CRS records of the
# written file: GDAL's WKT record in lasR, GeoTIFF keys holding 2949 in
# lasr-rs (DM-40, IO-26), and with them bit 4 of the global encoding, the
# number of records and the offset to the point data [example_2949.las#records,
# example_2949.las#header:global_encoding,
# example_2949.las#header:number_of_vlrs,
# example_2949.las#header:offset_to_point_data]
pipeline <- reader() + set_crs(2949) + write_las(out("example_2949.las"))
on <- fixture("lasr", "Example.las")
with <- list(ncores = sequential())
