# The pipeline of lasR's README: noise found and deleted, then a surface and a
# terrain model of 1 m, over two tiles.
# The buffer is given, since the classes depend on it: without one lasR takes the
# largest of the stages and lasr-rs their sum, and a point can change (D254).
#
# Covers: classify_with_sor, filter, rasterize with max, triangulate and its raster, one
#   after the other (ST-11, ST-12, ST-17)
# Golden: yes
# Deviations: none
pipeline <- classify_with_sor() + delete_noise() + chm(1, ofile = out("dsm.tif")) +
  dtm(1, ofile = out("dtm.tif"))
on <- c(fixture("terrain", "west.laz"), fixture("terrain", "east.laz"))
with <- list(ncores = sequential(), buffer = 50)
