# normalize(): heights above the triangulation of ground and water, on 100 by
# 100 m of Topography.las.
#
# Covers: transform_with a triangulation (ST-13)
# Golden: yes
# Deviations: none
pipeline <- reader_rectangles(273400, 5274400, 273500, 5274500) + normalize() +
  write_las(out("normalized.laz"))
on <- large("lasr", "Topography.las")
with <- list(ncores = sequential())
