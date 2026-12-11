# summarise on the two synthetic tiles that share an edge, by file.
#
# Covers: by-file ownership of points on and beyond a shared edge (DM-20, V13)
# Golden: yes
# Shows: 242 points for 225: the 17 points of each tile that lie in the closed
# box of the other are counted twice (V13)
# Deviations: V13: the 17 points of each tile in the closed box of the other,
# counted twice: npoints and the other fields
pipeline <- reader() + summarise(metrics = "count")
on <- fixture("synthetic", "edges", "tiles", c("west.las", "east.las"))
with <- list(ncores = sequential())
