# rasterize z_mean at 1 m on a circle that crosses the west edge of
# Megaplot.las, with a buffer of 10 m.
#
# Covers: a circle crossing the catalog box (DM-19, DM-27, DM-31, OQ-25)
# Golden: yes
# Shows: the grid covers the box of the whole circle, 31 by 31 cells, the 11
# columns west of the file included, and the cells are masked with the whole
# circle (lasR issue 147, v0.23). Before v0.23 the grid stopped at the west
# edge of the file, 20 columns, and 84 cells differed from the mask of the
# whole circle
# Deviations: none
pipeline <- reader_circles(684770, 5017900, 15) +
  rasterize(1, "z_mean", ofile = out("megaplot_circle_edge.tif"))
on <- large("lasr", "Megaplot.las")
with <- list(ncores = sequential(), buffer = 10)
