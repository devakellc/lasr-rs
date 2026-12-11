# summarise on the synthetic file defects/geokeys_count_too_large.las.
#
# Covers: header defects (IO-24, V27, V28), errors without a crash (EN-42)
# Golden: yes
# Deviations: V30: crs.wkt of the summary, which lasR makes with GDAL from the
# EPSG code
pipeline <- reader() + summarise()
on <- fixture("synthetic", "defects", "geokeys_count_too_large.las")
with <- list(ncores = sequential())
