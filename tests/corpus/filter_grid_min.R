# filter_with_grid(): the lowest point of each cell of 5 m.
#
# Covers: filter_grid (EN-29)
# Golden: yes
# Deviations: none
pipeline <- reader() + filter_with_grid(5, "min") + write_las(out("lowest.laz"))
on <- large("lasr", "Topography.las")
with <- list(ncores = sequential())
