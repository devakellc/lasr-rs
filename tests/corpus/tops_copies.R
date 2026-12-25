# local_maximum() on two copies of a file in one chunk.
#
# Covers: copies of a point (FX-30)
# Golden: yes
# Deviations: V384, V380: each top twice [tops.geojson#features,
# tops.geojson#ids]
pipeline <- reader() + local_maximum(5, ofile = out("tops.geojson"))
on <- c(fixture("lasr", "Example.las"), fixture("lasr", "Example.laz"))
with <- list(ncores = sequential(), chunk = 5000)
