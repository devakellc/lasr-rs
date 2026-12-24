# Heights above a triangulation without the triangles whose longest edge is 12
# m or more: the points in its holes are deleted, those outside its hull not.
#
# Covers: transform_with a triangulation with max_edge (ST-13)
# Golden: yes
# Deviations: none
tin <- triangulate(max_edge = 12, filter = keep_ground())
pipeline <- reader_rectangles(273400, 5274400, 273500, 5274500) + tin + transform_with(tin) +
  write_las(out("normalized_max_edge.laz"))
on <- large("lasr", "Topography.las")
with <- list(ncores = sequential())
