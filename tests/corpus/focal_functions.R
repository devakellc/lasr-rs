# The five functions of focal() with a window of 5 m on a raster of 1 m.
#
# Covers: focal (ST-10)
# Golden: yes
# Deviations: none
chm <- rasterize(1, "max", ofile = out("max.tif"))
pipeline <- reader() + chm +
  focal(chm, 5, "mean", ofile = out("mean.tif")) +
  focal(chm, 5, "median", ofile = out("median.tif")) +
  focal(chm, 5, "sum", ofile = out("sum.tif")) +
  focal(chm, 5, "min", ofile = out("lowest.tif")) +
  focal(chm, 5, "max", ofile = out("highest.tif"))
on <- large("lasr", "Topography.las")
with <- list(ncores = sequential())
