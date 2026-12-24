# local_maximum() on points, a window of 5 m and one of 3 m.
#
# Covers: local_maximum on points (ST-31, FX-30), features and their numbers
# (ST-30, IO-62)
# Golden: yes
# Deviations: V380: 2 of 177 tops have an equal height before them
# [tops.geojson#features, tops.geojson#ids]; V380: 3 of 297 tops
# [tops_3.geojson#features, tops_3.geojson#ids]
pipeline <- reader() + local_maximum(5, ofile = out("tops.geojson")) +
  local_maximum(3, ofile = out("tops_3.geojson"))
on <- large("lasr", "MixedConifer.las")
with <- list(ncores = sequential())
