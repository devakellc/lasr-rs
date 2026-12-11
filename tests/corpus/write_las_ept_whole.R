# write_las of the whole ept-test-multi dataset into one LAZ file.
#
# Covers: EPT source written whole (IO-37 to IO-42), points outside the
# bounds of ept.json (DM-24, V28)
# Golden: yes
# Shows: the 73,403 points are written: with buffer 0 write_las keeps buffer
# points (V2)
# Deviations: V32: the WKT record, GDAL's from the code of srs in lasR, the
# probe tile's in lasr-rs [ept_whole.laz#records,
# ept_whole.laz#header:offset_to_point_data]; OQ-17: the liblas copy of the
# WKT record lasR keeps, and the number of records and the offset to the point
# data [ept_whole.laz#records, ept_whole.laz#header:number_of_vlrs,
# ept_whole.laz#header:offset_to_point_data]
pipeline <- reader() + write_las(out("ept_whole.laz"))
on <- fixture("lasr", "ept-test-multi", "ept.json")
with <- list(ncores = sequential())
