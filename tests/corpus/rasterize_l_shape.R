# rasterize z_mean at 5 m on three tiles around an empty corner, by file.
#
# Covers: the cells a chunk writes (DM-29, DM-30), a point on the edge of the box
# of a file, on a cell line, beside no other file
# Golden: yes
# Deviations: V21: the point on the south edge of nw,
# whose cell no chunk writes [l_shape.tif#band:z_mean]
pipeline <- reader() +
  rasterize(5, "z_mean", ofile = out("l_shape.tif"))
on <- fixture("synthetic", "edges", "l_shape", c("se.las", "ne.las", "nw.las"))
with <- list(ncores = sequential())
