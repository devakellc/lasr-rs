# rasterize count at 7 m on edges/cell_lines.las cut into 35 m chunks at
# buffer 0, merged: a metric that streams, on chunks whose edges hold points.
#
# Covers: chunked rasters (DM-21, DM-29, DM-32, V1, V8, V21)
# Golden: yes
# Deviations: V8: 10 cells of cell_lines_grid.tif on the chunk line y = 1435,
# no-data in lasR, (row, column): (5, 0) (5, 1) (5, 2) (5, 3) (5, 4) (5, 5)
# (5, 6) (5, 7) (5, 8) (5, 9)
pipeline <- reader() + rasterize(7, "count", ofile = out("cell_lines_grid.tif"))
on <- fixture("synthetic", "edges", "cell_lines.las")
with <- list(ncores = sequential(), chunk = 35)
