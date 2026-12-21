# A rectangle on ept-test-multi written to LAS with buffer 0.
#
# Covers: bounded EPT query and write_las (V2, IO-53)
# Golden: yes
# Shows: the 73,403 points of the four tiles the rectangle touches are
# written, not the 2,102 inside the closed rectangle (V2)
# Deviations: V2: the 73,403 points written instead of the 2,102 in the
# rectangle [ept_rectangle.las#points, ept_rectangle.las#header]; V30: the WKT
# record, GDAL's WKT 2 for the code 2949 of srs in lasR, the WKT of the EPSG
# table for it in lasr-rs [ept_rectangle.las#records,
# ept_rectangle.las#header:offset_to_point_data];
# V50: the liblas copy of the WKT record lasR keeps, and the number of records
# and the offset to the point data [ept_rectangle.las#records,
# ept_rectangle.las#header:number_of_vlrs,
# ept_rectangle.las#header:offset_to_point_data]
pipeline <- reader_rectangles(273450, 5274450, 273500, 5274500) +
  write_las(out("ept_rectangle.las"))
on <- fixture("lasr", "ept-test-multi", "ept.json")
with <- list(ncores = sequential())
