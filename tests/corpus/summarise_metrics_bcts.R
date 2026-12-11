# summarise with metrics on the bcts tiles: one value per chunk and metric.
#
# Covers: summarise with metrics (ST-3, FX-10, FX-11), metrics in chunk order
# Golden: yes
# Deviations: V30: crs.wkt of the summary, which lasR makes with GDAL from the
# EPSG code
pipeline <- reader() +
  summarise(metrics = c("z_mean", "z_p95", "i_max", "count", "z_above350"))
on <- large("lasr", "bcts", paste0("bcts_", 1:4, ".laz"))
with <- list(ncores = concurrent_points(2))
