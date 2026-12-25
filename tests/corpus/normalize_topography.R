# normalize(): heights above the triangulation of ground and water, on 100 by
# 100 m of Topography.las.
#
# Covers: transform_with a triangulation (ST-13)
# Golden: yes
# Deviations: V25: the WKT record lasR adds, and with it bit 4 of the global
# encoding, the number of records and the offset to the point data
# [normalized.laz#records, normalized.laz#header:global_encoding,
# normalized.laz#header:number_of_vlrs,
# normalized.laz#header:offset_to_point_data]
pipeline <- reader_rectangles(273400, 5274400, 273500, 5274500) + normalize() +
  write_las(out("normalized.laz"))
on <- large("lasr", "Topography.las")
with <- list(ncores = sequential())
