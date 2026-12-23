# rasterize z_mean at 5 m with a window of 15 m on three tiles around an empty
# corner, by file at negative
# coordinates.
#
# Covers: cells that only the window of a point reaches (FX-15, DM-30, D142)
# Golden: yes
# Deviations: V21, V161, V162: cells on the edges of the boxes, and those that
# only a window reaches, which lasR leaves empty
# [l_shape_negative_window.tif#band:z_mean]
pipeline <- reader() +
  rasterize(c(5, 15), "z_mean", ofile = out("l_shape_negative_window.tif"))
on <- fixture("synthetic", "edges", "l_shape_negative", c("se.las", "ne.las", "nw.las"))
with <- list(ncores = sequential())
