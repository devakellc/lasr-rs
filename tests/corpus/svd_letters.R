# geometry_features() with some of its letters and normals that look up.
#
# Covers: features and always_up of svd (ST-35)
# Golden: yes
# Deviations: none
pipeline <- reader_rectangles(481300, 3812980, 481312, 3812992) +
  geometry_features(k = 8, features = "alocen",
  always_up = TRUE) +
  write_las(out("features.las"))
on <- large("lasr", "MixedConifer.las")
with <- list(ncores = sequential(), buffer = 10)
