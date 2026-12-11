# summarise with every metric function on Topography.las cut into four
# 150 m chunks: functions on Z, on other attributes, and without attribute.
#
# Covers: metric names and functions (FX-10, FX-11), aliases (DM-5), ST-3
# Golden: yes
# Deviations: V26: z_mode, i_mode and c_mode where values tie
# [/0/summary/metrics/z_mode, /0/summary/metrics/i_mode,
# /0/summary/metrics/c_mode]; V44: z_skew and z_kurt, which a test compares
# with the moments computed in 64 bits [/0/summary/metrics/z_skew,
# /0/summary/metrics/z_kurt]
pipeline <- reader() +
  summarise(zwbin = 10, iwbin = 1000, metrics = c(
    "z_median", "z_cv", "z_sum", "z_mode", "z_skew", "z_kurt", "z_p10",
    "z_p50", "z_p99", "z_above820", "i_median", "i_sum", "i_mode", "i_sd",
    "c_mode", "r_max", "n_mean", "Intensity_mean", "gpstime_min", "mean",
    "median", "count"))
on <- large("lasr", "Topography.las")
with <- list(ncores = sequential(), chunk = 150)
