# rasterize z_mean at 1 m on a circle that crosses the west edge of
# Megaplot.las, with a buffer of 10 m.
#
# Covers: a circle crossing the catalog box (DM-19, DM-27, DM-31, V16)
# Golden: yes
# Deviations: V16: 84 cells: lasR masks with the circle of V16, lasr-rs with
# the disc of the whole circle (DM-31) [megaplot_circle_edge.tif#band:z_mean]
pipeline <- reader_circles(684770, 5017900, 15) +
  rasterize(1, "z_mean", ofile = out("megaplot_circle_edge.tif"))
on <- large("lasr", "Megaplot.las")
with <- list(ncores = sequential(), buffer = 10)
