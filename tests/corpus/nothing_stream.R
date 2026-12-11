# nothing(stream = TRUE) on the four bcts tiles: the points are streamed and
# nothing is done; then summarise counts them.
#
# Covers: nothing (8.1), streaming mode (EN-16, EN-27)
# Golden: yes
# Deviations: V30: crs.wkt of the summary, which lasR makes with GDAL from the
# EPSG code
pipeline <- reader() + nothing(stream = TRUE) + summarise()
on <- large("lasr", "bcts", paste0("bcts_", 1:4, ".laz"))
with <- list(ncores = concurrent_points(2))
