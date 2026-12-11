# summarise on the virtual point cloud of the two edge tiles.
#
# Covers: VPC reading (IO-43 to IO-47), points beyond a declared box (V28)
# Golden: yes
# Shows: 234 points for 225: no point is dropped; the 9 points on x = 1100,
# the edge shared by the declared boxes, are counted by both chunks, and the
# points of a tile beyond its declared box are counted by the chunk whose box
# holds them (V13)
# Deviations: V13: the 9 points on x = 1100, counted twice: npoints and the
# other fields
pipeline <- reader() + summarise(metrics = "count")
on <- fixture("synthetic", "edges", "tiles.vpc")
with <- list(ncores = sequential())
