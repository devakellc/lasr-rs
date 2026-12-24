# classify_with_ptd() on the first returns of Topography.las, of which the
# points west of 273429 are written, the other returns with them.
#
# Covers: the filter of classify_with_ptd (ST-19)
# Golden: yes
# Deviations: V300: points of class 2 that are no first return lose their
# class in lasR and keep it by ST-19 [ptd_first.laz#attribute:Classification,
# ptd_first.laz#points]; V335: the class of point 25 of the file, at X
# 273357.50950, which is the first seed: 1 in lasR, 2 or 7 by ST-19
# [ptd_first.laz#attribute:Classification]
pipeline <- reader() + classify_with_ptd(filter = keep_first()) +
  write_las(out("ptd_first.laz"), filter = "X < 273429")
on <- large("lasr", "Topography.las")
with <- list(ncores = sequential())
