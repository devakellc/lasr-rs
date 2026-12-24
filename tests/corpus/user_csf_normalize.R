# Ground found by the cloth, then heights above it, as in the tutorial of lasR's
# Python package, without the sampling, which is random.
# The buffer is given, since the classes depend on it: without one lasR takes the
# largest of the stages and lasr-rs their sum, and a point can change (D254).
#
# Covers: classify_with_csf before triangulate and transform_with (ST-11, ST-13, ST-18)
# Golden: yes
# Deviations: none
del <- triangulate(filter = keep_ground())
pipeline <- classify_with_csf() + del + transform_with(del, "-") +
  write_las(out("*_processed.laz"))
on <- c(fixture("terrain", "west.laz"), fixture("terrain", "east.laz"))
with <- list(ncores = sequential(), buffer = 50)
