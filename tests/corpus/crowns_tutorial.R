# The trees of the tutorial of lasR: tops and crowns on a pit-filled raster of
# a triangulation of the first returns.
#
# Covers: local_maximum and region_growing on the raster of pit_fill (ST-31,
# ST-32)
# Golden: yes
# Deviations: V386: heights cut to 1/1000, by which one of 277 tops is the
# cell beside it [tops.geojson#features, tops.geojson#ids]; V386: the crown of
# that one, and thresholds from the cut heights [crowns.tif]
del <- triangulate(filter = keep_first())
chm <- rasterize(0.5, del, ofile = "")
filled <- pit_fill(chm, ofile = out("filled.tif"))
tops <- local_maximum_raster(filled, 3, ofile = out("tops.geojson"))
pipeline <- reader() + del + chm + filled + tops +
  region_growing(filled, tops, ofile = out("crowns.tif"))
on <- large("lasr", "MixedConifer.las")
with <- list(ncores = sequential())
