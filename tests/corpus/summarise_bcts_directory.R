# summarise on the directory of the bcts tiles.
#
# Covers: a directory as input, files in the order of the system (V19)
# Golden: yes
# Deviations: V19: the last bits of area, density and pulse_density; V30:
# crs.wkt of the summary, which lasR makes with GDAL from the EPSG code
pipeline <- reader() + summarise()
on <- large("lasr", "bcts")
with <- list(ncores = concurrent_points(2))
