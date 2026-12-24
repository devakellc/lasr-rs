# Tops and crowns on a pit-filled raster of the highest points, as the
# tutorial of lasR has them on one of a triangulation, which lasR does not
# repeat (V296).
#
# Covers: local_maximum and region_growing on the raster of pit_fill (ST-31,
# ST-32)
# Golden: yes
# Deviations: V380: 4 of 288 tops have an equal height before them
# [tops.geojson#features, tops.geojson#ids]; V380: their crowns, and the numbers
# after them [crowns.tif]; V386: the heights of cells, cut to 1/1000
# [tops.geojson#z]
chm <- rasterize(0.5, "max", ofile = "")
filled <- pit_fill(chm, ofile = out("filled.tif"))
tops <- local_maximum_raster(filled, 3, ofile = out("tops.geojson"))
pipeline <- reader() + chm + filled + tops +
  region_growing(filled, tops, ofile = out("crowns.tif"))
on <- large("lasr", "MixedConifer.las")
with <- list(ncores = sequential())
