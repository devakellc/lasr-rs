# summarise with metrics on the bcts tiles, buffer 10 m, after a reader
# filter that keeps a 5 m strip of bcts_3 along bcts_4: the chunk of bcts_4
# reads only buffer points.
#
# Covers: metrics of a chunk with buffer points only (ST-3, EN-46)
# Golden: yes
# Shows: the chunk of bcts_4 reads only buffer points: every metric of it is
# -9999, count included (V36)
# Deviations: V36: the second value of each metric, -9999 in lasR, while
# lasr-rs gives no value for a chunk without core points; V30: crs.wkt of the
# summary, which lasR makes with GDAL from the EPSG code
pipeline <- reader(filter = c("Y > 629995", "Y < 630000")) +
  summarise(metrics = c("count", "z_max"))
on <- large("lasr", "bcts", paste0("bcts_", 1:4, ".laz"))
with <- list(ncores = sequential(), buffer = 10)
