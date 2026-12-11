# rasterize z_mean of the ground points with default_value -1 on
# Topography.las.
#
# Covers: default_value (FX-14), a stage filter on rasterize
# Golden: yes
# Deviations: none
pipeline <- reader() +
  rasterize(5, "z_mean", filter = keep_ground(), default_value = -1,
            ofile = out("topo_ground_mean.tif"))
on <- large("lasr", "Topography.las")
with <- list(ncores = sequential())
