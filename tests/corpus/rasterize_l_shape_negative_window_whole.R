# rasterize z_mean at 5 m with a window of 15 m on three tiles around an empty
# corner at negative coordinates, in one chunk: the raster that
# rasterize_l_shape_negative_window makes by file in lasr-rs (D142).
#
# Covers: window (FX-15), a raster in one chunk and in several (VF-4, D142)
# Golden: yes
# Deviations: none
pipeline <- reader() +
  rasterize(c(5, 15), "z_mean",
            ofile = out("l_shape_negative_window_whole.tif"))
on <- fixture("synthetic", "edges", "l_shape_negative", c("se.las", "ne.las", "nw.las"))
with <- list(ncores = sequential(), chunk = 10000)
