# rasterize z_mean at 4 m with a window of 12 m, cut into 10 m chunks.
#
# Covers: the buffer of a window at an edge between chunks, one within a cell,
# one on a cell line (FX-15, DM-30, DM-32, D138)
# Golden: yes
# Deviations: V161: the cells that two chunks write
# [window_chunks.tif#band:z_mean]
pipeline <- reader() +
  rasterize(c(4, 12), "z_mean", ofile = out("window_chunks.tif"))
on <- fixture("synthetic", "edges", "window.las")
with <- list(ncores = sequential(), chunk = 10)
