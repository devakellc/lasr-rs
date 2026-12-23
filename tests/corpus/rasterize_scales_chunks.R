# rasterize the count at 2 m on two overlapping files of other scales, cut into
# 10 m chunks.
#
# Covers: the cell of a point that the scale of a chunk rounds over a cell line
# (DM-14, DM-29, DM-32, D136)
# Golden: yes
# Deviations: V8, V160: cells beside the edges between chunks
# [scales_count.tif#band:count]
pipeline <- reader() +
  rasterize(2, "count", ofile = out("scales_count.tif"))
on <- fixture("synthetic", "edges", "scales", c("coarse.las", "fine.las"))
with <- list(ncores = sequential(), chunk = 10)
