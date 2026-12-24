# load_raster() of cells of 10 m on multiples of 10 m: the value of the cell of
# each point, and the value between the centres, in two attributes.
#
# Covers: load_raster, transform_with a raster and = (ST-13, ST-15)
# Golden: yes
# Deviations: V330: the values between the centres within half a cell of the
# edge of the query, where lasR has no cells beyond it
# [loaded.laz#attribute:between, loaded.laz#extra_bytes, loaded.laz#points];
# V25: the WKT record lasR adds, and with it bit 4 of the global encoding, the
# number of records and the offset to the point data [loaded.laz#records,
# loaded.laz#header:global_encoding, loaded.laz#header:number_of_vlrs,
# loaded.laz#header:offset_to_point_data]; V93: the version, LAS 1.2 in lasR
# and 1.4 in lasr-rs, which defines extra bytes, and with it the header size
# and the offset to the point data [loaded.laz#header:version,
# loaded.laz#header:header_size, loaded.laz#header:offset_to_point_data]
dtm <- load_raster(fixture("raster", "topo_10m.tif"))
pipeline <- reader_rectangles(273400, 5274400, 273500, 5274500) +
  add_extrabytes("double", "cell", "Value of the cell") +
  add_extrabytes("double", "between", "Value between the centres") + dtm +
  transform_with(dtm, "=", store_in_attribute = "cell", bilinear = FALSE) +
  transform_with(dtm, "=", store_in_attribute = "between") +
  write_las(out("loaded.laz"))
on <- large("lasr", "Topography.las")
with <- list(ncores = sequential())
