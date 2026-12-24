# focal() on cells of 0.1 m with a size of 0.3 and of 0.5 m.
#
# Covers: the window of focal at small resolutions (ST-10)
# Golden: yes
# Deviations: V21, V368: a point on the south edge that lasR loses, and points
#   of the buffer in cells that reach beyond the query [max.tif#band:max];
#   V21, V295: the disc of 9 cells, where lasR gives the raster back, and the
#   cells around that point [size_03.tif#band:max]; V21: the cells around that
#   point [size_05.tif#band:max]
chm <- rasterize(0.1, "max", ofile = out("max.tif"))
pipeline <- reader_rectangles(481280, 3812940, 481287, 3812947) + chm +
  focal(chm, 0.3, "max", ofile = out("size_03.tif")) +
  focal(chm, 0.5, "max", ofile = out("size_05.tif"))
on <- large("lasr", "MixedConifer.las")
with <- list(ncores = sequential())
