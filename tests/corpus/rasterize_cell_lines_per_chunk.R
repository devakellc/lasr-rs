# rasterize count at 7 m on edges/cell_lines.las cut into 35 m chunks at
# buffer 0, one file per chunk.
#
# Covers: per-chunk raster windows (DM-30, DM-33, DM-23 at buffer 0, V21)
# Golden: yes
# Deviations: none
pipeline <- reader() + rasterize(7, "count", ofile = out("*_count.tif"))
on <- fixture("synthetic", "edges", "cell_lines.las")
with <- list(ncores = sequential(), chunk = 35)
