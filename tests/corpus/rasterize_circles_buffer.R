# rasterize z_mean at 1 m on two circles of Megaplot.las with a buffer of
# 10 m, merged.
#
# Covers: circular queries in a raster (DM-27, DM-31), user buffer
# Golden: yes
# Deviations: none
pipeline <- reader_circles(c(684850, 684900), c(5017900, 5017950), 15) +
  rasterize(1, "z_mean", ofile = out("megaplot_circles.tif"))
on <- large("lasr", "Megaplot.las")
with <- list(ncores = sequential(), buffer = 10)
