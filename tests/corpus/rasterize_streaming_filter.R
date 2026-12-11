# rasterize max and count at 5 m on Topography.las with a stage filter that
# keeps the ground points.
#
# Covers: streaming metrics with a stage filter (FX-13, EN-29)
# Golden: yes
# Deviations: none
pipeline <- reader() +
  rasterize(5, c("max", "count"), filter = keep_ground(),
            ofile = out("topo_ground_max.tif"))
on <- large("lasr", "Topography.las")
with <- list(ncores = sequential())
