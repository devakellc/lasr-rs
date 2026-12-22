# The synthetic file crs/wkt2_compound_root_code.las through summarise, write_las and
# rasterize: the CRS each one reports or writes.
#
# Covers: a compound WKT 2 with a code on its root only (DM-36, D29, D31, V65),
# written to LAS (IO-26) and to GeoTIFF (IO-56)
# Golden: yes
# Shows: lasR reports epsg 7415, as lasr-rs does; GDAL writes the CRS into the
# raster as user-defined keys (keys 3072 and 4096 hold 32767, key 2048 holds
# 4289), where IO-56 writes the codes the EPSG table gives its parts, 28992 and
# 5709 (V65)
# Deviations: V49: guid and file_source_id, which lasR sets to 0
# [wkt2_compound_root_code.las#header:guid,
# wkt2_compound_root_code.las#header:file_source_id]; V59: the version, LAS 1.2
# in lasR and 1.4 in lasr-rs, since a file of format 1 holds a WKT record only
# in LAS 1.4, and with it the header size and the offset to the point data
# [wkt2_compound_root_code.las#header:version,
# wkt2_compound_root_code.las#header:header_size,
# wkt2_compound_root_code.las#header:offset_to_point_data]; V15: PointSourceID
# above 32767, which lasR clamps
# [wkt2_compound_root_code.las#attribute:PointSourceID,
# wkt2_compound_root_code.las#points]
pipeline <- reader() + summarise() + write_las(out("wkt2_compound_root_code.las")) +
  rasterize(10, "max", ofile = out("wkt2_compound_root_code.tif"))
on <- fixture("synthetic", "crs", "wkt2_compound_root_code.las")
with <- list(ncores = sequential())
