# hulls() of two files.
#
# Covers: hulls without a triangulation (ST-33)
# Golden: yes
# Deviations: none
pipeline <- reader() + hulls(ofile = out("hulls.geojson"))
on <- c(fixture("synthetic", "edges", "tiles", "west.las"),
  fixture("synthetic", "edges", "tiles", "east.las"))
with <- list(ncores = sequential())
