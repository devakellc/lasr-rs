# local_maximum() of the intensity.
#
# Covers: use_attribute (ST-31)
# Golden: yes
# Deviations: V380: equal values in one window [tops.geojson#features,
# tops.geojson#ids]
pipeline <- reader() + local_maximum(5, 50, ofile = out("tops.geojson"),
  use_attribute = "Intensity")
on <- large("lasr", "MixedConifer.las")
with <- list(ncores = sequential())
