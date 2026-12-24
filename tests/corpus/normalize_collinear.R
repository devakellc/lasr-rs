# Heights above 30 ground points on one line.
#
# Covers: transform_with a triangulation of fewer than three places or of one
# line (ST-11, ST-13)
# Golden: yes
# Deviations: none
tin <- triangulate(filter = "Y < 2001")
pipeline <- reader() + tin + transform_with(tin) + summarise() +
  write_las(out("line.las"))
on <- fixture("synthetic", "edges", "window.las")
with <- list(ncores = sequential())
