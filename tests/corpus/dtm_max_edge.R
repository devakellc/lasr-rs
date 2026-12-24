# A triangulation without the triangles whose longest edge is 12 m or more,
# and one of these alone.
#
# Covers: max_edge above and below 0 (ST-11)
# Golden: yes
# Deviations: none
short <- triangulate(max_edge = 12, filter = keep_ground())
long <- triangulate(max_edge = -12, filter = keep_ground())
pipeline <- reader() + short + rasterize(4, short, ofile = out("short.tif")) +
  long + rasterize(4, long, ofile = out("long.tif"))
on <- large("lasr", "Topography.las")
with <- list(ncores = sequential())
