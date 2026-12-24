# classify_with_ptd() with another value than its default for every parameter:
# the points of class 2 keep theirs, since ground gets class 8.
#
# Covers: the parameters of classify_with_ptd (ST-19)
# Golden: yes
# Deviations: V335: the class of point 16 of the file, at X 273357.37850, which
# is the first seed: 2 in lasR, as in the file, 8 or 7 by ST-19
# [ptd_parameters.laz#attribute:Classification, ptd_parameters.laz#points]
pipeline <- reader() +
  classify_with_ptd(res = 25, angle = 12, distance = 0.8, spacing = 2, class = 8L) +
  write_las(out("ptd_parameters.laz"), filter = "X < 273428")
on <- large("lasr", "Topography.las")
with <- list(ncores = sequential())
