# summarise with metrics on the bcts tiles after a reader filter that leaves
# three of the four chunks without points.
#
# Covers: metrics of empty chunks (ST-3, EN-46)
# Golden: yes
# Shows: one value per chunk that has points: one value for four chunks
# Deviations: V30: crs.wkt of the summary, which lasR makes with GDAL from the
# EPSG code; OQ-15: area, which counts the chunks emptied by the filter
pipeline <- reader(filter = "Z > 410") + summarise(metrics = c("count", "z_max"))
on <- large("lasr", "bcts", paste0("bcts_", 1:4, ".laz"))
with <- list(ncores = sequential())
