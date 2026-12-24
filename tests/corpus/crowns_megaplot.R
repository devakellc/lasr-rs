# region_growing() on Megaplot.las, where trees lie at the edge of the file.
#
# Covers: region_growing (ST-32, FX-33), trees in cells beyond the box (ST-30)
# Golden: yes
# Deviations: V380, V383: 7 of 954 tops have an equal height before them, and 8
# are not written [tops.geojson#features, tops.geojson#ids]; V380: the crowns of
# the 7 [crowns_megaplot.tif]; V386: the heights of cells, cut to 1/1000
# [tops.geojson#z]
chm <- rasterize(1, "max", ofile = "")
tops <- local_maximum_raster(chm, 5, ofile = out("tops.geojson"))
pipeline <- reader() + chm + tops +
  region_growing(chm, tops, ofile = out("crowns_megaplot.tif"))
on <- large("lasr", "Megaplot.las")
with <- list(ncores = sequential())
