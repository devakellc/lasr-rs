# rasterize z_mean at 4 m with a window of 12 m, in one chunk: what
# rasterize_window_chunks computes in three.
#
# Covers: window (FX-15), a raster in one chunk and in several (VF-4)
# Golden: yes
# Deviations: none
pipeline <- reader() +
  rasterize(c(4, 12), "z_mean", ofile = out("window_whole.tif"))
on <- fixture("synthetic", "edges", "window.las")
with <- list(ncores = sequential())
