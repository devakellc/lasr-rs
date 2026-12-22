# rasterize z_mean at 5 m with a window of 15 m on three tiles around an empty
# corner, in one chunk: the raster of rasterize_l_shape_window and the cells
# that only a window reaches.
#
# Covers: window (FX-15), a raster in one chunk and in several (VF-4, OQ-95)
# Golden: yes
# Deviations: none
pipeline <- reader() +
  rasterize(c(5, 15), "z_mean", ofile = out("l_shape_window_whole.tif"))
on <- fixture("synthetic", "edges", "l_shape", c("se.las", "ne.las", "nw.las"))
with <- list(ncores = sequential(), chunk = 1000)
