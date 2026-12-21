# head n with a LASlib flag on the reader: the first 500 points of class 2 of
# Topography.las, in loaded mode.
#
# Covers: head n with a reader flag (7.2, FX-7, FX-16, OQ-26)
# Golden: yes
# Shows: 500 points, all of class 2
# Deviations: none
pipeline <- reader(filter = c("head 500", "-keep_class 2")) +
  summarise(metrics = "count")
on <- large("lasr", "Topography.las")
with <- list(ncores = sequential())
