# rasterize at 5 m with metrics that do not stream, merged, on the bcts tiles.
#
# Covers: non-streaming metrics (FX-10, FX-11, FX-15), buffer need, DM-32, V8
# Golden: yes
# Deviations: none
pipeline <- reader() +
  rasterize(5, c("z_mean", "z_sd", "i_mean", "z_p95", "z_above340"),
            ofile = out("bcts_metrics_5m.tif"))
on <- large("lasr", "bcts", paste0("bcts_", 1:4, ".laz"))
with <- list(ncores = concurrent_points(2))
