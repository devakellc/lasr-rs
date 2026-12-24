# geometry_features() of the points within 1 m, for which lasR is right.
#
# Covers: a radius of svd (ST-35)
# Golden: yes
# Deviations: V445: fewer than three neighbours, and the sign of a direction
# (FX-35) [features.las#attribute:lambda1, features.las#attribute:lambda2,
# features.las#attribute:lambda3, features.las#attribute:planarity,
# features.las#attribute:sphericity, features.las#attribute:inclination,
# features.las#attribute:normalX, features.las#attribute:normalY,
# features.las#attribute:normalZ]
pipeline <- reader_rectangles(481300, 3812980, 481312, 3812992) +
  geometry_features(r = 1, features = "Epsin") +
  write_las(out("features.las"))
on <- large("lasr", "MixedConifer.las")
with <- list(ncores = sequential(), buffer = 10)
