# summarise with its own filter and histogram bin widths on Topography.las.
#
# Covers: stage filter (EN-29), zwbin and iwbin (ST-3), Classification alias
# Golden: yes
# Deviations: V30: crs.wkt of the summary, which lasR makes with GDAL from the
# EPSG code
pipeline <- reader() +
  summarise(zwbin = 5, iwbin = 10, filter = "class %in% 1 2")
on <- large("lasr", "Topography.las")
with <- list(ncores = sequential())
