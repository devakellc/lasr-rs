# geometry_features() of the points within 1 m, for which lasR is right.
#
# Covers: a radius of svd (ST-35)
# Golden: yes
# Deviations: V396: no direction with fewer than three neighbours, and the
# sign of the others (FX-35) [features.las#attribute:normalX,
# features.las#attribute:normalY, features.las#attribute:normalZ,
# features.las#attribute:inclination]
pipeline <- reader_rectangles(481300, 3812980, 481312, 3812992) +
  geometry_features(r = 1, features = "Epsin") +
  write_las(out("features.las"))
on <- large("lasr", "MixedConifer.las")
with <- list(ncores = sequential(), buffer = 10)
