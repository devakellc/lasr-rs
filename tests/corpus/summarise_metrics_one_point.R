# summarise with metrics on three circles of the synthetic format 6 dataset:
# one that holds exactly one point, one inside the file that holds none, one
# that holds 124.
#
# Covers: metrics that need two points on a chunk of one point, and on a
# chunk without points (FX-11, FX-12, ST-3, OQ-27)
# Golden: yes
# Shows: the chunk of one point has a z_sd of -9999, lasR's no-data; the chunk
# without points has a count of 0 and null for z_mean and z_sd
# Deviations: none
pipeline <- reader_circles(
  xc = c(500017, 500017, 500022), yc = c(4400004, 4400016, 4400016),
  r = c(0.5, 0.5, 3)) +
  summarise(metrics = c("count", "z_mean", "z_sd"))
on <- fixture("synthetic", "pdrf6", "dataset.las")
with <- list(ncores = sequential())
