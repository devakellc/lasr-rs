# summarise on two files far apart, one with points outside its header box, cut
# into 10 m chunks.
#
# Covers: points outside the box of their file, by grid, with and without an
# owner (DM-18, DM-21, DM-24)
# Golden: yes
# Shows: 32 points in chunks of 16 and 16: the four outside the header box are
# dropped (V28). By DM-24 it is 16 and 18, chunks counted from the north-west;
# this golden file holds the numbers of lasR
# Deviations: V28: 16 and 16 points for 16 and 18, the two beyond the outer
# edges being owned [/0/summary/npoints, /0/summary/nsingle,
# /0/summary/npoints_per_return, /0/summary/npoints_per_class,
# /0/summary/z_histogram, /0/summary/i_histogram, /0/summary/density,
# /0/summary/pulse_density, /0/summary/metrics/count]
pipeline <- reader() + summarise(metrics = "count")
on <- fixture("synthetic", "edges", "strays", c("near.las", "far.las"))
with <- list(ncores = sequential(), chunk = 10)
