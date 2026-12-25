# max, min and count at 1 m on a circle of Megaplot.las with a buffer of 10 m,
# with nothing that needs the points loaded.
#
# Covers: streaming mode (EN-27, FX-13) with a query and a buffer (DM-32, D394)
# Golden: yes
# Shows: the cells of rasterize_circle_rim
# Deviations: none
pipeline <- reader_circles(684850, 5017900, 10) +
  rasterize(1, c("max", "min", "count"), ofile = out("circle_rim.tif"))
on <- large("lasr", "Megaplot.las")
with <- list(ncores = sequential(), buffer = 10)
