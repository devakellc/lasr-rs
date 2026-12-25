# geometry_features() of the 10 nearest points, all features, with a buffer in
# which lasR is right.
#
# Covers: svd (ST-35, FX-35)
# Golden: yes
# Deviations: FX-35: the sign of a direction [features.las#attribute:coeff00,
# features.las#attribute:coeff01, features.las#attribute:coeff02,
# features.las#attribute:coeff10, features.las#attribute:coeff11,
# features.las#attribute:coeff12, features.las#attribute:coeff20,
# features.las#attribute:coeff21, features.las#attribute:coeff22,
# features.las#attribute:normalX, features.las#attribute:normalY,
# features.las#attribute:normalZ]
pipeline <- reader_rectangles(481300, 3812980, 481312, 3812992) +
  geometry_features(k = 10, features = "*") +
  write_las(out("features.las"))
on <- large("lasr", "MixedConifer.las")
with <- list(ncores = sequential(), buffer = 10)
