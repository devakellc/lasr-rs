# rasterize z_mean at 5 m on a rectangle whose raster ends on a cell line, with
# a point of the buffer exactly on that line.
#
# Covers: a point of the buffer on the south outer edge of the raster of a query
# belongs to the cell beyond it (DM-29)
# Golden: yes
# Shows: the cell in column 0 of the last row is 36.5, the mean of the points
# north of y = 2020; 48.4 with the point at (1003, 2020)
# Deviations: none
pipeline <- reader_rectangles(1001, 2023, 1009, 2031) +
  rasterize(5, "z_mean", ofile = out("l_shape_query_edge.tif"))
on <- fixture("synthetic", "edges", "l_shape", c("se.las", "ne.las", "nw.las"))
with <- list(ncores = sequential())
