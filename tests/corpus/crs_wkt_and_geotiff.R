# The synthetic file crs/wkt_and_geotiff.las through summarise, write_las and
# rasterize: the CRS each one reports or writes.
#
# Covers: CRS read (DM-35, DM-36, V22), written to LAS (IO-26, V25) and to
# GeoTIFF (IO-56)
# Golden: yes
# Shows: lasR writes the WKT record (26917) and copies the GeoTIFF keys
# (32617): the file carries two CRS (V52)
# Deviations: V52: the GeoTIFF keys of the source (32617), which lasR copies
# beside the WKT record [wkt_and_geotiff.las#records,
# wkt_and_geotiff.las#header:number_of_vlrs,
# wkt_and_geotiff.las#header:offset_to_point_data]; V49: guid and
# file_source_id, which lasR sets to 0 [wkt_and_geotiff.las#header:guid,
# wkt_and_geotiff.las#header:file_source_id]; V59: the version, LAS 1.2 in lasR
# and 1.4 in lasr-rs, since a file of format 1 holds a WKT record only in LAS
# 1.4, and with it the header size and the offset to the point data
# [wkt_and_geotiff.las#header:version, wkt_and_geotiff.las#header:header_size,
# wkt_and_geotiff.las#header:offset_to_point_data]; V15: PointSourceID above
# 32767, which lasR clamps [wkt_and_geotiff.las#attribute:PointSourceID,
# wkt_and_geotiff.las#points]
pipeline <- reader() + summarise() + write_las(out("wkt_and_geotiff.las")) +
  rasterize(10, "max", ofile = out("wkt_and_geotiff.tif"))
on <- fixture("synthetic", "crs", "wkt_and_geotiff.las")
with <- list(ncores = sequential())
