# Heights above 30 ground points on one line, which make no triangle:
# lasR keeps all points, each above the ground point nearest to it.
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
