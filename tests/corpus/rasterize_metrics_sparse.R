# rasterize at 0.5 m on Example.las: cells with no point, one point or a few
# points, for the metrics that need two points or more.
#
# Covers: no-data rules of the metrics (FX-11, FX-14), cells with 0 or 1 point
# Golden: yes
# Deviations: V26: 6 cells of z_mode where values tie
# [example_sparse.tif#band:z_mode]; V44: 7 cells of z_skew and 5 of z_kurt
# beyond a relative 1e-5, which a test compares with the moments computed in
# 64 bits [example_sparse.tif#band:z_skew, example_sparse.tif#band:z_kurt]
pipeline <- reader() +
  rasterize(0.5, c("count", "z_mean", "z_sd", "z_cv", "z_skew", "z_kurt",
                   "z_median", "z_mode"),
            ofile = out("example_sparse.tif"))
on <- fixture("lasr", "Example.las")
with <- list(ncores = sequential())
