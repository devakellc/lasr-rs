# summarise on the bcts tiles where the two middle tiles only serve as a
# buffer.
#
# Covers: noprocess (EN-5, EN-7, DM-17)
# Golden: yes
# Deviations: V30: crs.wkt of the summary, which lasR makes with GDAL from the
# EPSG code; OQ-15: area, which leaves out the chunks flagged noprocess
pipeline <- reader() + summarise(metrics = "count")
on <- large("lasr", "bcts", paste0("bcts_", 1:4, ".laz"))
with <- list(ncores = sequential(), buffer = 10,
             noprocess = c(FALSE, TRUE, TRUE, FALSE))
