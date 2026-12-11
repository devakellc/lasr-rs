# Three circles on Topography.las: one inside, one crossing the south edge,
# one outside the file.
#
# Covers: reader_circles (DM-19, DM-22, V16), a query that meets no source
# Golden: yes
pipeline <- reader_circles(
  xc = c(273500, 273450, 280000), yc = c(5274500, 5274370, 5274500),
  r = c(30, 25, 10)) +
  summarise(metrics = "count")
on <- large("lasr", "Topography.las")
with <- list(ncores = sequential())
