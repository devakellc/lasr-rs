# Heights above the lowest point of each cell of 5 m, the value of the cell of
# a point as it is.
#
# Covers: transform_with a raster without bilinear (ST-13)
# Golden: yes
# Deviations: V330: 439 heights near the edge of the query, where the nearest
# cell with a value lies beyond it, which lasR does not read
# [normalized_nearest.laz#attribute:Z, normalized_nearest.laz#points]; V25: the
# WKT record lasR adds, and with it bit 4 of the global encoding, the number of
# records and the offset to the point data [normalized_nearest.laz#records,
# normalized_nearest.laz#header:global_encoding,
# normalized_nearest.laz#header:number_of_vlrs,
# normalized_nearest.laz#header:offset_to_point_data]
low <- rasterize(5, "min", filter = keep_ground(), ofile = out("low.tif"))
pipeline <- reader_rectangles(273400, 5274400, 273500, 5274500) + low +
  transform_with(low, bilinear = FALSE) +
  write_las(out("normalized_nearest.laz"))
on <- large("lasr", "Topography.las")
with <- list(ncores = sequential())
