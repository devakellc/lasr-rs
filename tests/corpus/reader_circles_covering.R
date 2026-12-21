# Two circles centred on Megaplot.las: one of radius 163.5 m, whose disc
# holds the whole box of the file, and one of radius 160 m, which crosses its
# four edges.
#
# Covers: a circle that holds the box it is clipped to becomes that box; one
# that crosses the box keeps its centre and radius (DM-19, ST-3, OQ-25)
# Golden: yes
# Shows: the first chunk counts every point and has the area of the box of
# the file; the second counts the points of its disc and has the area of the
# whole disc, larger than the box
# Deviations: none
pipeline <- reader_circles(
  xc = c(684880, 684880), yc = c(5017890, 5017890), r = c(163.5, 160)) +
  summarise(metrics = "count")
on <- large("lasr", "Megaplot.las")
with <- list(ncores = sequential())
