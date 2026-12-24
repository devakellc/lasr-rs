# Heights above a DTM of 2 m, interpolated between the centres of its cells.
#
# Covers: transform_with a raster, bilinear (ST-13)
# Golden: yes
# Deviations: V330: 5 heights within 5 m of the north edge of the query, by up
# to 3.2 mm, and 33 cells of dtm.tif in its rows 0 to 3, columns 5 to 16, by up
# to 0.051 m, where lasR reads 20 m beyond the edge and lasr-rs the cells of
# the raster besides: with a buffer of 24 m lasR has all but one of the heights
# and cells, by a step of the file and 0.06 mm
# [normalized_raster.laz#attribute:Z, normalized_raster.laz#points]; V25: the
# WKT record lasR adds, and with it bit 4 of the global encoding, the number of
# records and the offset to the point data [normalized_raster.laz#records,
# normalized_raster.laz#header:global_encoding,
# normalized_raster.laz#header:number_of_vlrs,
# normalized_raster.laz#header:offset_to_point_data]
tin <- triangulate(filter = keep_ground_and_water())
dtm <- rasterize(2, tin, ofile = out("dtm.tif"))
pipeline <- reader_rectangles(273400, 5274400, 273500, 5274500) + tin + dtm +
  transform_with(dtm) + write_las(out("normalized_raster.laz"))
on <- large("lasr", "Topography.las")
with <- list(ncores = sequential())
