# rasterize z_mean at 5 m with a window of 15 m on two rectangles inside two of
# the three tiles around an empty corner, with a buffer that holds the window.
#
# Covers: queries write the cells of their own region only (DM-30, D142), points
# of the buffer beyond the grid of the raster (FX-15)
# Golden: yes
# Deviations: none
pipeline <- reader_rectangles(c(1011, 1026), c(2023, 2004), c(1014, 1034),
                              c(2031, 2012)) +
  rasterize(c(5, 15), "z_mean", ofile = out("l_shape_window_queries.tif"))
on <- fixture("synthetic", "edges", "l_shape", c("se.las", "ne.las", "nw.las"))
with <- list(ncores = sequential(), buffer = 10)
