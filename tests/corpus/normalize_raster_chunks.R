# Heights above the lowest points of cells of 5 m, between the centres of the
# cells, on the four bcts tiles by file: a strip of 1.05 m across the edges
# between them, where the cells of the next tile count. Without the buffer of
# one cell lasR leaves them out (V330).
#
# Covers: transform_with a raster in chunks with a buffer (ST-10, ST-13)
# Golden: yes
# Deviations: V25: the WKT record lasR adds, and with it bit 4 of the global
# encoding, the number of records and the offset to the point data
# [strip.laz#records, strip.laz#header:global_encoding,
# strip.laz#header:number_of_vlrs, strip.laz#header:offset_to_point_data]
low <- rasterize(5, "min", ofile = out("low.tif"))
pipeline <- reader() + low + transform_with(low) +
  write_las(out("strip.laz"), filter = c("X >= 885100", "X < 885101.05"))
on <- large("lasr", "bcts", paste0("bcts_", 1:4, ".laz"))
with <- list(ncores = sequential(), buffer = 5)
