# region_growing() from tops of the points.
#
# Covers: region_growing from seeds of points (ST-32, FX-33)
# Golden: yes
# Deviations: V380: 2 of 177 tops [tops.geojson#features, tops.geojson#ids];
# V380: their crowns, and the numbers after them [crowns.tif]
chm <- rasterize(1, "max", ofile = "")
tops <- local_maximum(5, ofile = out("tops.geojson"))
pipeline <- reader() + chm + tops +
  region_growing(chm, tops, ofile = out("crowns.tif"))
on <- large("lasr", "MixedConifer.las")
with <- list(ncores = sequential())
