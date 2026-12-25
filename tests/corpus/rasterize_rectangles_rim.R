# max, min, count and z_mean at 1 m on two rectangles of Megaplot.las with a
# common edge within a column of cells, and a buffer of 10 m, in two rasters.
#
# Covers: metrics that stream take the points of the buffer in a query (DM-30
# to DM-32, D394), beside one that does not; cells that two queries write
# Golden: yes
# Shows: a cell on the common edge counts each of its points once, although both
# queries read them all
# Deviations: V21: the last cell of a column whose points on the south edge
#   y = 5017900 are lost by lasR [rectangles_rim.tif#band:max,
#   rectangles_rim.tif#band:min, rectangles_rim.tif#band:count,
#   rectangles_rim_mean.tif#band:z_mean]
pipeline <- reader_rectangles(
  c(684850, 684860.5), c(5017900, 5017900), c(684860.5, 684870),
  c(5017919, 5017919)) +
  rasterize(1, c("max", "min", "count"), ofile = out("rectangles_rim.tif")) +
  rasterize(1, "z_mean", ofile = out("rectangles_rim_mean.tif"))
on <- large("lasr", "Megaplot.las")
with <- list(ncores = sequential(), buffer = 10)
