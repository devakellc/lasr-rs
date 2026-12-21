# summarise with metrics before and after a delete_points that empties the
# first of two circles on Topography.las (lasR's test of issue 249).
#
# Covers: metrics of a chunk that a stage empties (ST-3, EN-46, OQ-27)
# Golden: yes
# Shows: both summarise give two rows; the second gives the emptied chunk a
# count of 0 and z_mean null
# Deviations: none
pipeline <- reader_circles(c(273400, 273600), c(5274500, 5274500), r = 20) +
  summarise(metrics = c("z_mean", "count")) +
  delete_points("X < 273500") +
  summarise(metrics = c("z_mean", "count"))
on <- large("lasr", "Topography.las")
with <- list(ncores = sequential())
