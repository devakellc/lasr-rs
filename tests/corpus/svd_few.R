# geometry_features() of 30 points, most of them alone within 1 m.
#
# Covers: svd with few neighbours (FX-35)
# Golden: yes
# Deviations: V445: fewer than three neighbours, and the sign of a direction
# (FX-35) [features.las#attribute:coeff00, features.las#attribute:coeff01,
# features.las#attribute:coeff02, features.las#attribute:coeff10,
# features.las#attribute:coeff11, features.las#attribute:coeff12,
# features.las#attribute:coeff20, features.las#attribute:coeff21,
# features.las#attribute:coeff22, features.las#attribute:normalX,
# features.las#attribute:normalY, features.las#attribute:normalZ,
# features.las#attribute:lambda1, features.las#attribute:lambda2,
# features.las#attribute:lambda3, features.las#attribute:anisotropy,
# features.las#attribute:planarity, features.las#attribute:sphericity,
# features.las#attribute:linearity, features.las#attribute:omnivariance,
# features.las#attribute:curvature, features.las#attribute:eigensum,
# features.las#attribute:inclination]
pipeline <- reader() + geometry_features(r = 1, features = "*") +
  write_las(out("features.las"))
on <- fixture("lasr", "Example.las")
with <- list(ncores = sequential())
