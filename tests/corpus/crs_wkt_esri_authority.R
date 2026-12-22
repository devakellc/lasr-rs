# The synthetic file crs/wkt_esri_authority.las through summarise, write_las and
# rasterize: the CRS each one reports or writes.
#
# Covers: a WKT whose root code is of the ESRI authority (DM-36, D27, V62),
# written to LAS (IO-26) and to GeoTIFF (IO-56)
# Golden: yes
# Shows: lasR reports the code of the ESRI authority as the epsg of the summary,
# 102100 (V62); GDAL writes the CRS into the raster as user-defined keys
# Deviations: V49: guid and file_source_id, which lasR sets to 0
# [wkt_esri_authority.las#header:guid,
# wkt_esri_authority.las#header:file_source_id]; V59: the version, LAS 1.2 in
# lasR and 1.4 in lasr-rs, since a file of format 1 holds a WKT record only in
# LAS 1.4, and with it the header size and the offset to the point data
# [wkt_esri_authority.las#header:version,
# wkt_esri_authority.las#header:header_size,
# wkt_esri_authority.las#header:offset_to_point_data]; V15: PointSourceID above
# 32767, which lasR clamps [wkt_esri_authority.las#attribute:PointSourceID,
# wkt_esri_authority.las#points]
pipeline <- reader() + summarise() + write_las(out("wkt_esri_authority.las")) +
  rasterize(10, "max", ofile = out("wkt_esri_authority.tif"))
on <- fixture("synthetic", "crs", "wkt_esri_authority.las")
with <- list(ncores = sequential())
