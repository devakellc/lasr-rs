# classify_with_ptd() on the first returns of Topography.las, of which the
# points west of 273429 are written, the other returns with them.
#
# Covers: the filter of classify_with_ptd (ST-19)
# Golden: yes
# Deviations: none
pipeline <- reader() + classify_with_ptd(filter = keep_first()) +
  write_las(out("ptd_first.laz"), filter = "X < 273429")
on <- large("lasr", "Topography.las")
with <- list(ncores = sequential())
