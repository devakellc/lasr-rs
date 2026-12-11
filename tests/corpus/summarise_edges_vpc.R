# summarise on the virtual point cloud of the two edge tiles.
#
# Covers: VPC reading (IO-43 to IO-47), points beyond a declared box (V28)
# Golden: yes
# Shows: 234 points for 225: points beyond the declared boxes are dropped and
# those in both boxes counted twice (V13, V28)
pipeline <- reader() + summarise(metrics = "count")
on <- fixture("synthetic", "edges", "tiles.vpc")
with <- list(ncores = sequential())
