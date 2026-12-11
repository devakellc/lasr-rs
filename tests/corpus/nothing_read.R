# nothing(read = TRUE): the points are loaded and nothing is done; then
# summarise counts them.
#
# Covers: nothing (8.1), loaded mode
# Golden: yes
# Deviations: V30: crs.wkt of the summary, which lasR makes with GDAL from the
# EPSG code
pipeline <- reader() + nothing(read = TRUE) + summarise()
on <- fixture("lasr", "Example.las")
with <- list(ncores = sequential())
