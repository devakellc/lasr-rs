# max, min, count and z_mean at 1 m on a circle of Megaplot.las with a buffer
# of 10 m, in two rasters.
#
# Covers: metrics that stream take the points of the buffer in a query (DM-30
# to DM-32, D394), beside one that does not
# Golden: yes
# Shows: the cells with a value are the same in both rasters. With the points
# of the disc alone the first would miss some at the rim, and others would have
# another value
# Deviations: none
pipeline <- reader_circles(684850, 5017900, 10) +
  rasterize(1, c("max", "min", "count"), ofile = out("circle_rim.tif")) +
  rasterize(1, "z_mean", ofile = out("circle_rim_mean.tif"))
on <- large("lasr", "Megaplot.las")
with <- list(ncores = sequential(), buffer = 10)
