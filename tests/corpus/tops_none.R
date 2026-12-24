# local_maximum() above a height that no point has: a file without a feature.
#
# Covers: an empty layer (IO-62)
# Golden: yes
# Deviations: none
pipeline <- reader() + local_maximum(5, 1000, ofile = out("tops.geojson"))
on <- large("lasr", "MixedConifer.las")
with <- list(ncores = sequential())
