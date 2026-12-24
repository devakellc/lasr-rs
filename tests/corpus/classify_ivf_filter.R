# classify_with_ivf() of the ground points alone, among which it counts too.
#
# Covers: the filter of classify_with_ivf (EN-29, ST-17)
# Golden: yes
# Deviations: none
pipeline <- reader_rectangles(273400, 5274400, 273500, 5274500) +
  classify_with_ivf(2, 6L, filter = keep_ground()) +
  write_las(out("ivf_ground.laz"))
on <- large("lasr", "Topography.las")
with <- list(ncores = sequential())
