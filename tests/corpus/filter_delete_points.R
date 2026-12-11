# delete_points removes the ground points of Topography.las before summarise.
#
# Covers: the stage filter, algoname "filter" (EN-29)
# Golden: yes
# Deviations: V30: crs.wkt of the summary, which lasR makes with GDAL from the
# EPSG code
pipeline <- reader() + delete_points(keep_ground()) + summarise()
on <- large("lasr", "Topography.las")
with <- list(ncores = sequential())
