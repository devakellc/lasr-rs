# Plots of an inventory: circles of 11.28 m, each written as it is and
# normalised, with metrics of its heights. The second lies on both tiles.
#
# Covers: circles with a buffer for triangulate, and summarise of heights (ST-3, ST-11,
#   ST-13, EN-12)
# Golden: yes
# Deviations: V404: the area of the circles, by 6 * 10^-9 of 1,199 square
# metres, and the densities by it [/1/summary/area, /1/summary/density,
# /1/summary/pulse_density]
read <- reader(xc = c(273440, 273480, 273530), yc = c(5274460, 5274440, 5274430), r = 11.28)
metrics <- summarise(metrics = c("z_mean", "z_p95", "i_median", "count"))
pipeline <- read + write_las(out("plot_*.las")) + normalize() + metrics +
  write_las(out("plot_*_norm.las"))
on <- c(fixture("terrain", "west.laz"), fixture("terrain", "east.laz"))
with <- list(ncores = sequential())
