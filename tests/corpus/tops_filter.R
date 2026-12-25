# local_maximum() of the points of a high intensity.
#
# Covers: the filter of local_maximum (ST-31)
# Golden: yes
# Deviations: V380: equal heights in one window [tops.geojson#features,
# tops.geojson#ids]
pipeline <- reader() + local_maximum(5, filter = "Intensity > 100",
  ofile = out("tops.geojson"))
on <- large("lasr", "MixedConifer.las")
with <- list(ncores = sequential())
