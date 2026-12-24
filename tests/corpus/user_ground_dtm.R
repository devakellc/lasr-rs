# Ground found by the densification, and the terrain model of what it finds.
# The buffer is given, since the classes depend on it: without one lasR takes the
# largest of the stages and lasr-rs their sum, and a point can change (D254).
#
# Covers: classify_with_ptd before triangulate, by file (ST-11, ST-12, ST-19, D344)
# Golden: yes
# Deviations: none
pipeline <- classify_with_ptd() + dtm(1, ofile = out("dtm.tif"))
on <- c(fixture("terrain", "west.laz"), fixture("terrain", "east.laz"))
with <- list(ncores = sequential(), buffer = 50)
