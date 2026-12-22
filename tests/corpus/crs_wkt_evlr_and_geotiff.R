# The synthetic file crs/wkt_evlr_and_geotiff.las through summarise, write_las and
# rasterize: the CRS each one reports or writes.
#
# Covers: a WKT in an extended record beside GeoTIFF key records of another code
# (DM-35, D32, V66), written to LAS (IO-26) and to GeoTIFF (IO-56)
# Golden: yes
# Shows: lasR sets the CRS from key 3072 (32617) and reads the WKT of the
# extended record (26917) only when the keys and the ordinary records give no
# valid CRS: epsg 32617 with GDAL's WKT of 32617, a raster of key 3072 = 32617,
# and a LAS 1.2 file with the key records and a WKT record of 32617, without the
# WKT of 26917 (V66)
# Deviations: V49: guid and file_source_id, which lasR sets to 0
# [wkt_evlr_and_geotiff.las#header:guid,
# wkt_evlr_and_geotiff.las#header:file_source_id]; V66: the CRS lasR writes, the
# key records of the source and GDAL's WKT of 32617, where lasr-rs writes the
# WKT record of 26917 alone [wkt_evlr_and_geotiff.las#records,
# wkt_evlr_and_geotiff.las#header:number_of_vlrs,
# wkt_evlr_and_geotiff.las#header:offset_to_point_data]; V59: the version, LAS
# 1.2 in lasR and 1.4 in lasr-rs, since a file of format 1 holds a WKT record
# only in LAS 1.4, and with it the header size and the offset to the point data
# [wkt_evlr_and_geotiff.las#header:version,
# wkt_evlr_and_geotiff.las#header:header_size,
# wkt_evlr_and_geotiff.las#header:offset_to_point_data]; V15: PointSourceID
# above 32767, which lasR clamps
# [wkt_evlr_and_geotiff.las#attribute:PointSourceID,
# wkt_evlr_and_geotiff.las#points]
pipeline <- reader() + summarise() + write_las(out("wkt_evlr_and_geotiff.las")) +
  rasterize(10, "max", ofile = out("wkt_evlr_and_geotiff.tif"))
on <- fixture("synthetic", "crs", "wkt_evlr_and_geotiff.las")
with <- list(ncores = sequential())
