# Heights above a DTM of 2 m, interpolated between the centres of its cells.
#
# Covers: transform_with a raster, bilinear (ST-13)
# Golden: yes
# Deviations: none
tin <- triangulate(filter = keep_ground_and_water())
dtm <- rasterize(2, tin, ofile = out("dtm.tif"))
pipeline <- reader_rectangles(273400, 5274400, 273500, 5274500) + tin + dtm +
  transform_with(dtm) + write_las(out("normalized_raster.laz"))
on <- large("lasr", "Topography.las")
with <- list(ncores = sequential())
