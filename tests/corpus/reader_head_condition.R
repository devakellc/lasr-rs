# head n with a condition on the reader: the first 1,000 ground points of
# Topography.las, in streaming mode.
#
# Covers: head n counts the points that pass the other filters of the reader
# (7.2, FX-16, OQ-26)
# Golden: yes
# Shows: 1,000 points, all of class 2
# Deviations: none
pipeline <- reader(filter = "head 1000" + keep_ground()) + summarise()
on <- large("lasr", "Topography.las")
with <- list(ncores = sequential())
