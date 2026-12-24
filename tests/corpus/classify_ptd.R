# classify_with_ptd() with its default parameters on the whole of
# Topography.las, of which the points west of 273429 are written.
#
# Covers: classify_with_ptd (ST-19)
# Golden: yes
# Deviations: none
pipeline <- reader() + classify_with_ptd() +
  write_las(out("ptd.laz"), filter = "X < 273429")
on <- large("lasr", "Topography.las")
with <- list(ncores = sequential())
