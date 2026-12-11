# summarise with every metric function on Topography.las cut into four
# 150 m chunks: functions on Z, on other attributes, and without attribute.
#
# Covers: metric names and functions (FX-10, FX-11), aliases (DM-5), ST-3
# Golden: yes
# Deviations: V26: z_mode, i_mode and c_mode where values tie; V44: z_skew and
# z_kurt beyond a relative 1e-5; V30: crs.wkt of the summary, which lasR makes
# with GDAL from the EPSG code
pipeline <- reader() +
  summarise(zwbin = 10, iwbin = 1000, metrics = c(
    "z_median", "z_cv", "z_sum", "z_mode", "z_skew", "z_kurt", "z_p10",
    "z_p50", "z_p99", "z_above820", "i_median", "i_sum", "i_mode", "i_sd",
    "c_mode", "r_max", "n_mean", "Intensity_mean", "gpstime_min", "mean",
    "median", "count"))
on <- large("lasr", "Topography.las")
with <- list(ncores = sequential(), chunk = 150)
