# summarise on the bcts tiles with a user buffer of 20 m: buffer points are
# not counted.
#
# Covers: user buffer (EN-15), core points only (ST-3, DM-20, V13)
# Golden: yes
# Deviations: V30: crs.wkt of the summary, which lasR makes with GDAL from the
# EPSG code
pipeline <- reader() + summarise()
on <- large("lasr", "bcts", paste0("bcts_", 1:4, ".laz"))
with <- list(ncores = concurrent_points(2), buffer = 20)
