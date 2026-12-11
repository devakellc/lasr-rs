# rasterize at 5 m with the four metrics that stream, merged, on
# Topography.las.
#
# Covers: streaming metrics (FX-13), band names, merged raster (DM-27, DM-32)
# Golden: yes
# Deviations: none
pipeline <- reader() +
  rasterize(5, c("max", "min", "count", "z_max"), ofile = out("topo_5m.tif"))
on <- large("lasr", "Topography.las")
with <- list(ncores = sequential())
