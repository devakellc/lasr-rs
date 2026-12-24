# geometry_features() of points on both sides of the edges of chunks of 50 m,
# for which lasR has no buffer.
#
# Covers: svd in chunks (ST-35)
# Golden: yes
# Deviations: V394: neighbours in another chunk
# [features.las#attribute:lambda1, features.las#attribute:lambda2,
# features.las#attribute:lambda3, features.las#attribute:anisotropy,
# features.las#attribute:inclination]
pipeline <- reader(filter = c("X >= 481294", "X < 481306", "Y >= 3812944",
  "Y < 3812956")) +
  geometry_features(k = 10, features = "Eai") +
  write_las(out("features.las"))
on <- large("lasr", "MixedConifer.las")
with <- list(ncores = sequential(), chunk = 50)
