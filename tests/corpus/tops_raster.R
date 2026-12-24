# local_maximum_raster() on the highest Z of cells of 1 m.
#
# Covers: local_maximum on a raster (ST-31, FX-32)
# Golden: yes
# Deviations: V386: the heights of cells, cut to 1/1000 [tops.geojson#z]
chm <- rasterize(1, "max", ofile = "")
pipeline <- reader() + chm +
  local_maximum_raster(chm, 5, ofile = out("tops.geojson"))
on <- large("lasr", "MixedConifer.las")
with <- list(ncores = sequential())
