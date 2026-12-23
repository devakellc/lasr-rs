# rasterize z_mean at 5 m on three tiles around an empty corner, by file at negative
# coordinates.
#
# Covers: the cells a chunk writes (DM-29, DM-30), a point on the edge of the box
# of a file, on a cell line, beside no other file
# Golden: yes
# Deviations: V8, V21: the points on the east edge of nw,
# whose cells no chunk writes or a neighbour overwrites
# [l_shape_negative.tif#band:z_mean]
pipeline <- reader() +
  rasterize(5, "z_mean", ofile = out("l_shape_negative.tif"))
on <- fixture("synthetic", "edges", "l_shape_negative", c("se.las", "ne.las", "nw.las"))
with <- list(ncores = sequential())
