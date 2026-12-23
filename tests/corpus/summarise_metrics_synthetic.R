# summarise with every metric function on three circles of the synthetic
# format 6 dataset, which is in the repository: on Z, on other attributes,
# with aliases and with an absolute value.
#
# Covers: metric names and functions (FX-10, FX-11), aliases (DM-5), as
# summarise_all_metrics does on a file of the data directory
# Golden: yes
# Shows: an absolute value works in a metric as in a condition; an attribute
# that is not there reads as 0
# Deviations: V26: z_mode, i_mode and u_mode where values tie
# [/0/summary/metrics/z_mode, /0/summary/metrics/i_mode,
# /0/summary/metrics/u_mode]; V44: z_skew, z_kurt and i_skew, which a test
# compares with the moments computed in 64 bits [/0/summary/metrics/z_skew,
# /0/summary/metrics/z_kurt, /0/summary/metrics/i_skew]; V15: the last bits
# of the metrics of the scan angle, which lasR holds in 32 bits
# [/0/summary/metrics/a_mean, /0/summary/metrics/|a|_mean,
# /0/summary/metrics/|ScanAngle|_max]
pipeline <- reader_circles(
  xc = c(500022, 500030, 500040), yc = c(4400016, 4400016, 4400020),
  r = c(3, 9, 5)) +
  summarise(metrics = c(
    "max", "min", "mean", "median", "sd", "cv", "sum", "count", "p95",
    "above205", "z_mode", "z_skew", "z_kurt", "z_p0", "z_p33.3", "z_p99.9",
    "z_p100", "i_max", "Intensity_cv", "i_mode", "i_skew", "i_above450.5",
    "a_mean", "|a|_mean", "|ScanAngle|_max", "c_mode", "r_mean", "n_sum",
    "u_mode", "u_median", "t_min", "t_sd", "X_mean", "y_max", "o_mean",
    "Amplitude_max", "Amplitude_sd", "Amplitude_count"))
on <- fixture("synthetic", "pdrf6", "dataset.las")
with <- list(ncores = sequential())
