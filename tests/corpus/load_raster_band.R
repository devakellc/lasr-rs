# load_raster() of the second band of a file whose origin is 4 m beside a
# multiple of its resolution: the value of the cell of each point.
#
# Covers: band and the grid of load_raster (ST-15)
# Golden: yes
# Deviations: none
dtm <- load_raster(fixture("raster", "topo_10m_beside.tif"), band = 2L)
pipeline <- reader_rectangles(273400, 5274400, 273500, 5274500) +
  add_extrabytes("double", "cell", "Value of the cell") + dtm +
  transform_with(dtm, "=", store_in_attribute = "cell", bilinear = FALSE) +
  write_las(out("band.laz"))
on <- large("lasr", "Topography.las")
with <- list(ncores = sequential())
