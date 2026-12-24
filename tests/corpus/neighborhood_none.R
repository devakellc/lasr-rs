# neighborhood_metrics() of tops of a raster within 0.01 m, where most have no
# point.
#
# Covers: trees without a neighbour (ST-36)
# Golden: yes
# Deviations: ST-36: features without a number [metrics.geojson#ids]; V395: the
# metrics of no point [metrics.geojson#attribute:count,
# metrics.geojson#attribute:z_mean]; V386: the heights of cells, cut to 1/1000
# [metrics.geojson#z, tops.geojson#z]
chm <- rasterize(1, "max", ofile = "")
tops <- local_maximum_raster(chm, 10, ofile = out("tops.geojson"))
pipeline <- reader() + chm + tops +
  neighborhood_metrics(tops, c("count", "z_mean"), k = 0, r = 0.01,
    ofile = out("metrics.geojson"))
on <- large("lasr", "MixedConifer.las")
with <- list(ncores = sequential())
