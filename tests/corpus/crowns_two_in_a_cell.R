# region_growing() on cells of 5 m from tops in windows of 2 m.
#
# Covers: two seeds in a cell (FX-33)
# Golden: yes
# Deviations: V380: 6 of 771 tops [tops.geojson#features, tops.geojson#ids];
# V389: the last seed has the cell [crowns.tif]
chm <- rasterize(5, "max", ofile = "")
tops <- local_maximum(2, ofile = out("tops.geojson"))
pipeline <- reader() + chm + tops +
  region_growing(chm, tops, ofile = out("crowns.tif"))
on <- large("lasr", "MixedConifer.las")
with <- list(ncores = sequential())
