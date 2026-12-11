# A reader with two conditions, combined with "and", on Topography.las.
#
# Covers: reader filter as conditions (ST-1, FX-1, FX-2, EN-29)
# Golden: yes
# Deviations: V30: crs.wkt of the summary, which lasR makes with GDAL from the
# EPSG code
pipeline <- reader(filter = keep_first() + keep_z_above(800)) + summarise()
on <- large("lasr", "Topography.las")
with <- list(ncores = sequential())
