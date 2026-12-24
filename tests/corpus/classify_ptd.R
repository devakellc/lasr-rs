# classify_with_ptd() with its default parameters on the whole of
# Topography.las, of which the points west of 273429 are written.
#
# Covers: classify_with_ptd (ST-19)
# Golden: yes
# Deviations: V335: the class of point 2 of the file, at X 273357.17825, which
# is the first seed: 1 in lasR, 2 or 7 by ST-19
# [ptd.laz#attribute:Classification, ptd.laz#points]
pipeline <- reader() + classify_with_ptd() +
  write_las(out("ptd.laz"), filter = "X < 273429")
on <- large("lasr", "Topography.las")
with <- list(ncores = sequential())
