# The reader flag -drop_z_above 820 on Topography.las, then summarise.
#
# Covers: reader flags (FX-7)
# Golden: yes
# Deviations: V30: crs.wkt of the summary, which lasR makes with GDAL from the
# EPSG code
pipeline <- reader(filter = "-drop_z_above 820") + summarise(zwbin = 10, iwbin = 1000)
on <- large("lasr", "Topography.las")
with <- list(ncores = sequential())
