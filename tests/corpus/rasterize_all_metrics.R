# rasterize at 10 m on Topography.las with the metric functions that the
# other cases do not use.
#
# Covers: metrics in a raster (FX-10, FX-11, FX-15), band names
# Golden: yes
# Deviations: V26: cells where values tie: 642 of z_mode, 500 of i_mode, 3 of
# c_mode [topo_metrics_10m.tif#band:z_mode, topo_metrics_10m.tif#band:i_mode,
# topo_metrics_10m.tif#band:c_mode]; V44: cells of z_skew (673) and z_kurt
# (167) beyond a relative 1e-5, which a test compares with the moments
# computed in 64 bits [topo_metrics_10m.tif#band:z_skew,
# topo_metrics_10m.tif#band:z_kurt]
pipeline <- reader() +
  rasterize(10, c("z_median", "z_cv", "z_sum", "z_mode", "z_skew", "z_kurt",
                  "z_p10", "i_median", "i_sum", "i_mode", "c_mode", "z_sd"),
            ofile = out("topo_metrics_10m.tif"))
on <- large("lasr", "Topography.las")
with <- list(ncores = sequential())
