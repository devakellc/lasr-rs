# Heights above a triangulation without the triangles whose longest edge is 12
# m or more: the points in its holes are deleted, those outside its hull not.
#
# Covers: transform_with a triangulation with max_edge (ST-13)
# Golden: yes
# Deviations: V25: the WKT record lasR adds, and with it bit 4 of the global
# encoding, the number of records and the offset to the point data
# [normalized_max_edge.laz#records,
# normalized_max_edge.laz#header:global_encoding,
# normalized_max_edge.laz#header:number_of_vlrs,
# normalized_max_edge.laz#header:offset_to_point_data]
tin <- triangulate(max_edge = 12, filter = keep_ground())
pipeline <- reader_rectangles(273400, 5274400, 273500, 5274500) + tin + transform_with(tin) +
  write_las(out("normalized_max_edge.laz"))
on <- large("lasr", "Topography.las")
with <- list(ncores = sequential())
