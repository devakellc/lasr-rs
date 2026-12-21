# Three circles on Topography.las: one inside, one crossing the south edge,
# one outside the file.
#
# Covers: reader_circles (DM-19, DM-22, ST-3, OQ-25), a query that meets no
# source
# Golden: yes
# Shows: the circle that crosses the south edge keeps its centre and radius
# (lasR issue 147, v0.23): the 2,308 points of the disc, and the area of the
# whole disc. The area, 4,790.9 m2, is that of the two whole discs that meet
# the file; the third circle, outside it, makes no chunk, adds no area and
# has no row of metrics: count has two rows. Before v0.23 lasR replaced the
# second circle by the circle centred on the clipped box with half its width
# as radius: 2,484 points
# Deviations: none
pipeline <- reader_circles(
  xc = c(273500, 273450, 280000), yc = c(5274500, 5274370, 5274500),
  r = c(30, 25, 10)) +
  summarise(metrics = "count")
on <- large("lasr", "Topography.las")
with <- list(ncores = sequential())
