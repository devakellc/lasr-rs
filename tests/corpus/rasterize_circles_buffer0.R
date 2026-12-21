# rasterize z_mean at 1 m on two circles of Megaplot.las with no user buffer,
# merged.
#
# Covers: circular queries in a raster at buffer 0 (DM-27, DM-31, P2b-1)
# Golden: yes
# Deviations: none
pipeline <- reader_circles(c(684850, 684900), c(5017900, 5017950), 15) +
  rasterize(1, "z_mean", ofile = out("megaplot_circles_b0.tif"))
on <- large("lasr", "Megaplot.las")
with <- list(ncores = sequential())
