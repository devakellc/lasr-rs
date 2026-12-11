# Three circles on Topography.las: one inside, one crossing the south edge,
# one outside the file.
#
# Covers: reader_circles (DM-19, DM-22, V16), a query that meets no source
# Golden: yes
# Shows: the circle that crosses the south edge is replaced by the circle
# centred on the clipped box with half its width as radius, cut by the box:
# 2,484 points instead of the 2,308 of the disc, and the area of that shape
# (V16)
# Deviations: V16: the points and the area of the second circle, 2,484 points
# in lasR, 2,308 in the disc; V30: crs.wkt of the summary, which lasR makes
# with GDAL from the EPSG code
pipeline <- reader_circles(
  xc = c(273500, 273450, 280000), yc = c(5274500, 5274370, 5274500),
  r = c(30, 25, 10)) +
  summarise(metrics = "count")
on <- large("lasr", "Topography.las")
with <- list(ncores = sequential())
