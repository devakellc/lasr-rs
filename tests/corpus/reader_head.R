# A reader that keeps the first 1,000 points of Topography.las ("head n"), in
# a pipeline that loads the points.
#
# Covers: the reader filter head n in loaded mode (7.2, FX-16, OQ-26)
# Golden: yes
# Shows: the 1,000 first records of the file are read and counted; the
# metrics are those of these points
# Deviations: none
pipeline <- reader(filter = "head 1000") +
  summarise(metrics = c("count", "z_max"))
on <- large("lasr", "Topography.las")
with <- list(ncores = sequential())
