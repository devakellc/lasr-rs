# set_crs with a code on Example.las, whose CRS is in GeoTIFF keys (26917),
# then write_las.
#
# Covers: set_crs on a source with GeoTIFF keys (DM-37, IO-26)
# Golden: yes
# Shows: the GeoTIFF keys of the source (26917) are kept beside the new WKT
# (2949): the file carries two CRS (V37)
# Deviations: V37: the GeoTIFF keys of the source (26917) that lasR keeps
# beside the new WKT; OQ-19: the CRS records of the written file; OQ-18: bit 4
# of the global encoding of the written LAS 1.2 file
pipeline <- reader() + set_crs(2949) + write_las(out("example_2949.las"))
on <- fixture("lasr", "Example.las")
with <- list(ncores = sequential())
