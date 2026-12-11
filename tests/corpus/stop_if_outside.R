# stop_if_outside before the reader: only the chunk of bcts_2 meets the box,
# and summarise has metrics, so the pipeline is not streamed.
#
# Covers: stop_if outside_bbox (EN-47), chunks not read
# Golden: yes
# Shows: only bcts_2 is read and counted
# Deviations: V30: crs.wkt of the summary, which lasR makes with GDAL from the
# EPSG code; OQ-15: area, which leaves out the stopped chunks
pipeline <- stop_if_outside(885100, 629450, 885150, 629500) + reader() +
  summarise(metrics = "count")
on <- large("lasr", "bcts", paste0("bcts_", 1:4, ".laz"))
with <- list(ncores = sequential())
