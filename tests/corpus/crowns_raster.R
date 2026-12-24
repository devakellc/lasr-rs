# region_growing() from the tops of the raster that it grows on.
#
# Covers: region_growing (ST-32, FX-33)
# Golden: yes
# Deviations: none
chm <- rasterize(1, "max", ofile = "")
tops <- local_maximum_raster(chm, 5, ofile = out("tops.geojson"))
pipeline <- reader() + chm + tops +
  region_growing(chm, tops, ofile = out("crowns.tif"))
on <- large("lasr", "MixedConifer.las")
with <- list(ncores = sequential())
