# rasterize at 5 m with a window of 11 m on Topography.las.
#
# Covers: window (FX-15), buffer need of a window
# Golden: yes
# Deviations: none
pipeline <- reader() +
  rasterize(c(5, 11), "z_mean", ofile = out("topo_window.tif"))
on <- large("lasr", "Topography.las")
with <- list(ncores = sequential())
