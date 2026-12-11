# rasterize count and z_mean at 7 m on edges/cell_lines.las, merged.
#
# Covers: DM-28, DM-29 at a resolution that does not divide the extent,
# non-streaming metric (FX-15)
# Golden: yes
# Shows: with a non-streaming metric the window has a buffer row; the points
# on the south edge y = 1400 fall into it and are lost (V21)
# Deviations: V21: 4 cells of the last row, whose points lie on the south edge
# y = 1400 and are lost by lasR [cell_lines_7m.tif#band:count,
# cell_lines_7m.tif#band:z_mean]
pipeline <- reader() +
  rasterize(7, c("count", "z_mean"), ofile = out("cell_lines_7m.tif"))
on <- fixture("synthetic", "edges", "cell_lines.las")
with <- list(ncores = sequential())
