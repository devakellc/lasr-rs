# max, min and count at 1 m, of first returns alone, on two rectangles of
# Megaplot.las with a common edge within a column of cells, and a buffer of 10 m.
#
# Covers: streaming mode (EN-27, FX-13) with queries, a buffer and the filter of
# the stage (DM-32, D394); cells that two queries write
# Golden: yes
# Deviations: V21: the last cell of a column whose point on the south edge
#   y = 5017900 is lost by lasR [rectangles_rim.tif#band:max,
#   rectangles_rim.tif#band:count]
pipeline <- reader_rectangles(
  c(684850, 684860.5), c(5017900, 5017900), c(684860.5, 684870),
  c(5017919, 5017919)) +
  rasterize(1, c("max", "min", "count"), filter = keep_first(),
            ofile = out("rectangles_rim.tif"))
on <- large("lasr", "Megaplot.las")
with <- list(ncores = sequential(), buffer = 10)
