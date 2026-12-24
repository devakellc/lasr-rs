# local_maximum() on the points of Megaplot.las, where most heights occur more
# than once.
#
# Covers: local_maximum on points (ST-31, FX-30)
# Golden: yes
# Deviations: V380: 5 of 1,007 tops have an equal height before them
# [tops.geojson#features, tops.geojson#ids]
pipeline <- reader() + local_maximum(5, ofile = out("tops.geojson"))
on <- large("lasr", "Megaplot.las")
with <- list(ncores = sequential())
