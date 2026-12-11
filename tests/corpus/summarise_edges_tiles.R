# summarise on the two synthetic tiles that share an edge, by file.
#
# Covers: by-file ownership of points on and beyond a shared edge (DM-20, V13)
# Golden: yes
# Shows: 242 points for 225: the 17 points of each tile that lie in the closed
# box of the other are counted twice (V13)
# Deviations: V13: the 17 points of each tile in the closed box of the other,
# counted twice [/0/summary/npoints, /0/summary/nsingle, /0/summary/nwithheld,
# /0/summary/nsynthetic, /0/summary/npoints_per_return,
# /0/summary/npoints_per_class, /0/summary/z_histogram,
# /0/summary/i_histogram, /0/summary/density, /0/summary/pulse_density,
# /0/summary/metrics/count]
pipeline <- reader() + summarise(metrics = "count")
on <- fixture("synthetic", "edges", "tiles", c("west.las", "east.las"))
with <- list(ncores = sequential())
