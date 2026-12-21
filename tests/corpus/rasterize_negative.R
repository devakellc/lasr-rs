# rasterize max and count at 1 m on edges/negative.las, merged: a grid with
# negative coordinates.
#
# Covers: DM-28 rounding of negative values, DM-29
# Golden: yes
# Deviations: none
pipeline <- reader() +
  rasterize(1, c("max", "count"), ofile = out("negative_1m.tif"))
on <- fixture("synthetic", "edges", "negative.las")
with <- list(ncores = sequential())
