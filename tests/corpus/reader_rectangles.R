# Two rectangles on Topography.las, the second crossing the east edge of the
# file.
#
# Covers: reader_rectangles (DM-19, DM-22), area of a query (ST-3)
# Golden: yes
# Deviations: V30: crs.wkt of the summary, which lasR makes with GDAL from the
# EPSG code
pipeline <- reader_rectangles(
  xmin = c(273400, 273600), ymin = c(5274400, 5274500),
  xmax = c(273450, 273700), ymax = c(5274480, 5274560)) +
  summarise(metrics = "count")
on <- large("lasr", "Topography.las")
with <- list(ncores = sequential())
