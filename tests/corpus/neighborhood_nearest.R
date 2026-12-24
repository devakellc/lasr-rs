# neighborhood_metrics() of the 10 nearest points of each top.
#
# Covers: neighborhood_metrics (ST-36)
# Golden: yes
# Deviations: ST-36: features without a number [metrics.geojson#ids]; V306: the
# tenth neighbour of a tree with two at its distance
# [metrics.geojson#attribute:z_mean]
tops <- local_maximum(10, ofile = out("tops.geojson"))
pipeline <- reader() + tops +
  neighborhood_metrics(tops, c("count", "z_mean", "i_max"), k = 10,
    ofile = out("metrics.geojson"))
on <- large("lasr", "MixedConifer.las")
with <- list(ncores = sequential())
