# summarise on two overlapping files of other scales, cut into 10 m chunks.
#
# Covers: by-grid ownership of points that the scale of a chunk rounds over an
# edge between chunks (DM-14, DM-21, D136)
# Golden: yes
# Shows: 54 points for 53: the chunk in the middle, which coarse.las gives
# steps of 0.25, counts two points of fine.las that the first chunk counts too,
# and a third point is counted by no chunk (V160)
# Deviations: V160: two points counted twice and one never, in 13, 30 and 11
# points for 13, 29 and 11 [/0/summary/npoints, /0/summary/nsingle,
# /0/summary/npoints_per_return, /0/summary/npoints_per_class,
# /0/summary/z_histogram, /0/summary/i_histogram, /0/summary/density,
# /0/summary/pulse_density, /0/summary/metrics/count]
pipeline <- reader() + summarise(metrics = "count")
on <- fixture("synthetic", "edges", "scales", c("coarse.las", "fine.las"))
with <- list(ncores = sequential(), chunk = 10)
