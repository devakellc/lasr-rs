# rasterize z_mean at 1 m on a circle of radius 163.5 m whose disc holds the
# whole box of Megaplot.las, with a buffer of 10 m.
#
# Covers: a circle that holds the box it is clipped to is that box: the grid
# of the file, no mask (DM-19, DM-27, DM-31, OQ-25)
# Golden: yes
# Shows: no cell is masked; the mask of the whole circle (DM-31) would make
# one corner cell no-data
# Deviations: none
pipeline <- reader_circles(684880, 5017890, 163.5) +
  rasterize(1, "z_mean", ofile = out("megaplot_circle_covering.tif"))
on <- large("lasr", "Megaplot.las")
with <- list(ncores = sequential(), buffer = 10)
