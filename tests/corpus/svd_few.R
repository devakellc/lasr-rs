# geometry_features() of 30 points, most of them alone within 1 m.
#
# Covers: svd with few neighbours (FX-35)
# Golden: yes
# Deviations: V396: no direction with fewer than three neighbours, and the
# sign of the others (FX-35) [features.las#attribute:coeff00,
# features.las#attribute:coeff01, features.las#attribute:coeff02,
# features.las#attribute:coeff10, features.las#attribute:coeff11,
# features.las#attribute:coeff12, features.las#attribute:coeff20,
# features.las#attribute:coeff21, features.las#attribute:coeff22,
# features.las#attribute:normalX, features.las#attribute:normalY,
# features.las#attribute:normalZ, features.las#attribute:inclination]
pipeline <- reader() + geometry_features(r = 1, features = "*") +
  write_las(out("features.las"))
on <- fixture("lasr", "Example.las")
with <- list(ncores = sequential())
