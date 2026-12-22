# summarise on three tiles around an empty corner, cut into 20 m chunks.
#
# Covers: by-grid chunks where a square meets no file (DM-18), points on the
# edges and on the corner that chunks share (DM-21)
# Golden: yes
# Shows: 202 points for 196: the four points on the edges between squares are
# counted by each square they touch, that on the corner by four (V1). The
# square of the empty corner makes a chunk, since a file touches its edge
# Deviations: V1: 67, 67, 2 and 66 points for 64, 65, 1 and 66
# [/0/summary/npoints, /0/summary/nsingle,
# /0/summary/npoints_per_return, /0/summary/npoints_per_class,
# /0/summary/z_histogram, /0/summary/i_histogram, /0/summary/density,
# /0/summary/pulse_density, /0/summary/metrics/count]
pipeline <- reader() + summarise(metrics = "count")
on <- fixture("synthetic", "edges", "l_shape", c("se.las", "ne.las", "nw.las"))
with <- list(ncores = sequential(), chunk = 20)
