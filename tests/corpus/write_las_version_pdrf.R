# write_las of Example.las as LAS 1.4, point format 6.
#
# Covers: version and pdrf of write_las (IO-25)
# Golden: yes
# Deviations: V31: the CRS records: lasR copies the GeoTIFF keys of
# Example.las (26917) and adds GDAL's WKT, lasr-rs writes the WKT that the
# table of DM-40 gives for 26917, alone [example_14_6.las#records,
# example_14_6.las#header:number_of_vlrs,
# example_14_6.las#header:offset_to_point_data]
pipeline <- reader() + write_las(out("example_14_6.las"), version = 4, pdrf = 6)
on <- fixture("lasr", "Example.las")
with <- list(ncores = sequential())
