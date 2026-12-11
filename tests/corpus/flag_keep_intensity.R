# The reader flag -keep_intensity 200 400 on Topography.las, then summarise.
#
# Covers: reader flags (FX-7)
# Golden: yes
# Deviations: V30: crs.wkt of the summary, which lasR makes with GDAL from the
# EPSG code
pipeline <- reader(filter = "-keep_intensity 200 400") + summarise(zwbin = 10, iwbin = 1000)
on <- large("lasr", "Topography.las")
with <- list(ncores = sequential())
