# sort_points(): the points by cells of 50 m.
#
# Covers: sort (ST-20)
# Golden: yes
# Deviations: none
pipeline <- reader() + sort_points() + write_las(out("sorted.laz"))
on <- large("lasr", "Topography.las")
with <- list(ncores = sequential())
