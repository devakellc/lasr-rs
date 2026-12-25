# local_maximum() on Megaplot.las in chunks of 50 m, where tops lie on the
# edges of chunks.
#
# Covers: trees in chunks (ST-30)
# Golden: yes
# Deviations: V380, V383: tops on an edge twice, and equal heights
# [tops.geojson#features]; V382: numbers with gaps [tops.geojson#ids]
pipeline <- reader() + local_maximum(3, ofile = out("tops.geojson"))
on <- large("lasr", "Megaplot.las")
with <- list(ncores = sequential(), chunk = 50)
