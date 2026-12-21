# write_las of the whole ept-test-multi dataset into one LAZ file.
#
# Covers: EPT source written whole (IO-37 to IO-42), points outside the
# bounds of ept.json (DM-24, V28)
# Golden: yes
# Shows: the 73,403 points are written: lasR takes the 7 points outside
# boundsConforming for buffer points, which write_las keeps at buffer 0;
# lasr-rs owns them (DM-24), so the file is the same
# Deviations: V30: the WKT record, GDAL's WKT 2 for the code 2949 of srs in
# lasR, the WKT of the EPSG table for it in lasr-rs [ept_whole.laz#records,
# ept_whole.laz#header:offset_to_point_data]; V50: the liblas copy of the WKT
# record lasR keeps, and the number of records and the offset to the point data
# [ept_whole.laz#records, ept_whole.laz#header:number_of_vlrs,
# ept_whole.laz#header:offset_to_point_data]
pipeline <- reader() + write_las(out("ept_whole.laz"))
on <- fixture("lasr", "ept-test-multi", "ept.json")
with <- list(ncores = sequential())
