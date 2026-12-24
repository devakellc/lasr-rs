# focal() with windows of several sizes on a raster of 2 m: the raster itself,
# the four neighbours, eight, and a disc whose circle passes through centres.
#
# Covers: the window of focal (ST-10)
# Golden: yes
# Deviations: none
chm <- rasterize(2, "max", ofile = out("max.tif"))
pipeline <- reader() + chm +
  focal(chm, 1, "max", ofile = out("size_1.tif")) +
  focal(chm, 4, "max", ofile = out("size_4.tif")) +
  focal(chm, 6, "max", ofile = out("size_6.tif")) +
  focal(chm, 20, "max", ofile = out("size_20.tif"))
on <- large("lasr", "MixedConifer.las")
with <- list(ncores = sequential())
