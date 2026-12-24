# Heights above two ground points.
#
# Covers: transform_with a triangulation of fewer than three places or of one
# line (ST-11, ST-13)
# Golden: yes
# Deviations: none
tin <- triangulate(filter = c("X < 1002", "Y < 2001"))
pipeline <- reader() + tin + transform_with(tin) + summarise()
on <- fixture("synthetic", "edges", "window.las")
with <- list(ncores = sequential())
