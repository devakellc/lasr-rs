# The ground of each tile and its normalised points, two files for each, as in
# lasR's tutorial.
#
# Covers: write_las before and after transform_with (ST-13, EN-29)
# Golden: yes
# Deviations: none
del <- triangulate(filter = keep_ground())
pipeline <- write_las(out("*_ground.laz"), filter = keep_ground()) + del +
  transform_with(del, "-") + write_las(out("*_normalized.laz"))
on <- c(fixture("terrain", "west.laz"), fixture("terrain", "east.laz"))
with <- list(ncores = sequential())
