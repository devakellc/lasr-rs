# neighborhood_metrics() within 1 m, for which lasR is right.
#
# Covers: a radius of neighborhood_metrics (ST-36)
# Golden: yes
# Deviations: ST-36: features without a number [metrics.geojson#ids]
tops <- local_maximum(10, ofile = out("tops.geojson"))
pipeline <- reader() + tops +
  neighborhood_metrics(tops, c("count", "z_mean"), k = 0, r = 1,
    ofile = out("metrics.geojson"))
on <- large("lasr", "MixedConifer.las")
with <- list(ncores = sequential())
