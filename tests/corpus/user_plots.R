# Plots of an inventory: circles of 11.28 m, each written as it is and
# normalised, with metrics of its heights. The second lies on both tiles.
#
# Covers: circles with a buffer for triangulate, and summarise of heights (ST-3, ST-11,
#   ST-13, EN-12)
# Golden: yes
# Deviations: none
read <- reader(xc = c(273440, 273480, 273530), yc = c(5274460, 5274440, 5274430), r = 11.28)
metrics <- summarise(metrics = c("z_mean", "z_p95", "i_median", "count"))
pipeline <- read + write_las(out("plot_*.las")) + normalize() + metrics +
  write_las(out("plot_*_norm.las"))
on <- c(fixture("terrain", "west.laz"), fixture("terrain", "east.laz"))
with <- list(ncores = sequential())
