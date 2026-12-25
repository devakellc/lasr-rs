# region_growing() with other limits and small crowns.
#
# Covers: the parameters of region_growing (FX-33)
# Golden: yes
# Deviations: V386: the heights of cells, cut to 1/1000 [tops.geojson#z]
chm <- rasterize(1, "max", ofile = "")
tops <- local_maximum_raster(chm, 5, ofile = out("tops.geojson"))
pipeline <- reader() + chm + tops +
  region_growing(chm, tops, th_tree = 5, th_seed = 0.6, th_cr = 0.7,
    max_cr = 7, ofile = out("crowns.tif"))
on <- large("lasr", "MixedConifer.las")
with <- list(ncores = sequential())
