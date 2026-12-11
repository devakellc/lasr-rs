# rasterize count and max at 5 m on extrabytes/all_types.las with a stage
# filter on a scaled extra-bytes attribute: metrics that stream skip the
# points the filter rejects.
#
# Covers: extra-bytes values in a condition (DM-3), streaming metrics with a
# stage filter (FX-13)
# Golden: yes
# Deviations: none
pipeline <- reader() +
  rasterize(5, c("count", "max"), filter = "t4_scaled > 994.57",
            ofile = out("all_types_filtered.tif"))
on <- fixture("synthetic", "extrabytes", "all_types.las")
with <- list(ncores = sequential())
