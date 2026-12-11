# rasterize max and count at 1 m on edges/cell_lines.las, whose points lie
# on, and one step beside, the lines of 1 m and 7 m cells. Merged.
#
# Covers: grid alignment and the cell of a point (DM-28, DM-29)
# Golden: yes
# Deviations: none
pipeline <- reader() +
  rasterize(1, c("max", "count"), ofile = out("cell_lines_1m.tif"))
on <- fixture("synthetic", "edges", "cell_lines.las")
with <- list(ncores = sequential())
