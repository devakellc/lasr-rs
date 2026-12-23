# rasterize z_mean at 5 m with a window of 15 m on three tiles around an empty
# corner, cut into 10 m chunks, two squares of which meet no file.
#
# Covers: cells that only the window of a point reaches, by grid (FX-15, DM-30,
# D142)
# Golden: yes
# Deviations: V21, V161, V162: cells near the edges between chunks, and two
# that only a window reaches, which lasR leaves empty
# [l_shape_window_chunks.tif#band:z_mean]
pipeline <- reader() +
  rasterize(c(5, 15), "z_mean", ofile = out("l_shape_window_chunks.tif"))
on <- fixture("synthetic", "edges", "l_shape", c("se.las", "ne.las", "nw.las"))
with <- list(ncores = sequential(), chunk = 10)
