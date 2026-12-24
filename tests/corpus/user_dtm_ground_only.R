# A terrain model as lasR's benchmark makes it: the reader keeps the ground alone.
#
# Covers: a filter of the reader before triangulate (EN-13, ST-11, ST-12)
# Golden: yes
# Deviations: none
tri <- triangulate()
pipeline <- reader(filter = keep_ground()) + tri + rasterize(1, tri, ofile = out("dtm.tif"))
on <- c(fixture("terrain", "west.laz"), fixture("terrain", "east.laz"))
with <- list(ncores = sequential())
