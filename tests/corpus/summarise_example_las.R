# summarise on Example.las, one LAS 1.0 file of format 1, by file.
#
# Covers: reader by file, summarise without metrics (ST-3), result summary
# Golden: yes
# Deviations: V30: crs.wkt of the summary, which lasR makes with GDAL from the
# EPSG code
pipeline <- reader() + summarise()
on <- fixture("lasr", "Example.las")
with <- list(ncores = sequential())
