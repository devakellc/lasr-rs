# Three circles on Topography.las: one inside, one crossing the south edge,
# one outside the file.
#
# Covers: reader_circles (DM-19, DM-22, V16), a query that meets no source
# Golden: yes
# Shows: the circle that crosses the south edge is replaced by the circle
# centred on the clipped box with half its width as radius, cut by the box:
# 2,484 points instead of the 2,308 of the disc, and the area of that shape
# (V16)
# Deviations: V16: the second circle, 2,484 points in lasR, 2,308 in the disc,
# and its area [/0/summary/npoints, /0/summary/nsingle, /0/summary/nwithheld,
# /0/summary/nsynthetic, /0/summary/npoints_per_return,
# /0/summary/npoints_per_class, /0/summary/z_histogram,
# /0/summary/i_histogram, /0/summary/density, /0/summary/pulse_density,
# /0/summary/area, /0/summary/metrics/count/1]
pipeline <- reader_circles(
  xc = c(273500, 273450, 280000), yc = c(5274500, 5274370, 5274500),
  r = c(30, 25, 10)) +
  summarise(metrics = "count")
on <- large("lasr", "Topography.las")
with <- list(ncores = sequential())
