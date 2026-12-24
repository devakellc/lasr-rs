# load_raster() of cells of 10 m on multiples of 10 m: the value of the cell of
# each point, and the value between the centres, in two attributes.
#
# Covers: load_raster, transform_with a raster and = (ST-13, ST-15)
# Golden: yes
# Deviations: none
dtm <- load_raster(fixture("raster", "topo_10m.tif"))
pipeline <- reader_rectangles(273400, 5274400, 273500, 5274500) +
  add_extrabytes("double", "cell", "Value of the cell") +
  add_extrabytes("double", "between", "Value between the centres") + dtm +
  transform_with(dtm, "=", store_in_attribute = "cell", bilinear = FALSE) +
  transform_with(dtm, "=", store_in_attribute = "between") +
  write_las(out("loaded.laz"))
on <- large("lasr", "Topography.las")
with <- list(ncores = sequential())
