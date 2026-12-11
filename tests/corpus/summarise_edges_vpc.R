# summarise on the virtual point cloud of the two edge tiles.
#
# Covers: VPC reading (IO-43 to IO-47), points beyond a declared box (V28)
# Golden: yes
# Shows: 234 points for 225: no point is dropped; the 9 points on x = 1100,
# the edge shared by the declared boxes, are counted by both chunks, and the
# points of a tile beyond its declared box are counted by the chunk whose box
# holds them (V13)
# Deviations: V13: the 9 points on x = 1100, counted twice
# [/0/summary/npoints, /0/summary/nsingle, /0/summary/nwithheld,
# /0/summary/nsynthetic, /0/summary/npoints_per_return,
# /0/summary/npoints_per_class, /0/summary/z_histogram,
# /0/summary/i_histogram, /0/summary/density, /0/summary/pulse_density,
# /0/summary/metrics/count]
pipeline <- reader() + summarise(metrics = "count")
on <- fixture("synthetic", "edges", "tiles.vpc")
with <- list(ncores = sequential())
