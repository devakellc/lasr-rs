# region_growing() in chunks of 50 m from tops of a raster, some of which
# share a number.
#
# Covers: the numbers of trees in chunks (ST-30)
# Golden: yes
# Deviations: V381, V382: numbers of two trees, and gaps [tops.geojson#ids];
# V381, V388: crowns with the number of another tree [crowns.tif]; V386: the
# heights of cells, cut to 1/1000 [tops.geojson#z]
chm <- rasterize(1, "max", ofile = "")
tops <- local_maximum_raster(chm, 5, ofile = out("tops.geojson"))
pipeline <- reader() + chm + tops +
  region_growing(chm, tops, ofile = out("crowns.tif"))
on <- large("lasr", "MixedConifer.las")
with <- list(ncores = sequential(), chunk = 50)
