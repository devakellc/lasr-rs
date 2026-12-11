# nothing(loop = TRUE): the points are loaded and visited one by one; then
# summarise counts them.
#
# Covers: nothing (8.1), loop
# Golden: yes
# Deviations: V30: crs.wkt of the summary, which lasR makes with GDAL from the
# EPSG code
pipeline <- reader() + nothing(loop = TRUE) + summarise()
on <- fixture("lasr", "Example.las")
with <- list(ncores = sequential())
