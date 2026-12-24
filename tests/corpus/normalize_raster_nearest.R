# Heights above the lowest point of each cell of 5 m, the value of the cell of
# a point as it is.
#
# Covers: transform_with a raster without bilinear (ST-13)
# Golden: yes
# Deviations: none
low <- rasterize(5, "min", filter = keep_ground(), ofile = out("low.tif"))
pipeline <- reader_rectangles(273400, 5274400, 273500, 5274500) + low +
  transform_with(low, bilinear = FALSE) +
  write_las(out("normalized_nearest.laz"))
on <- large("lasr", "Topography.las")
with <- list(ncores = sequential())
