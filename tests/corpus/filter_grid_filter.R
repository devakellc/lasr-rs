# filter_with_grid() with a filter: the lowest ground point of each cell of 5 m.
#
# Covers: filter_grid with a filter (EN-29)
# Golden: yes
# Deviations: none
pipeline <- reader() + filter_with_grid(5, "min", filter = keep_ground()) +
  write_las(out("lowest_ground.laz"))
on <- large("lasr", "Topography.las")
with <- list(ncores = sequential())
