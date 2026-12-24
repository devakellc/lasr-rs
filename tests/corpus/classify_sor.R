# classify_with_sor() on 100 by 100 m of Topography.las.
#
# Covers: classify_with_sor (ST-17)
# Golden: yes
# Deviations: none
pipeline <- reader_rectangles(273400, 5274400, 273500, 5274500) +
  classify_with_sor(8, 2) + write_las(out("sor.laz"))
on <- large("lasr", "Topography.las")
with <- list(ncores = sequential())
