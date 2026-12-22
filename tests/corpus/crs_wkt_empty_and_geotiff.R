# The synthetic file crs/wkt_empty_and_geotiff.las through summarise, write_las and
# rasterize: the CRS each one reports or writes.
#
# Covers: a WKT record of NULs only beside GeoTIFF key records (DM-35, D30,
# V64), written to LAS (IO-26) and to GeoTIFF (IO-56)
# Golden: yes
# Shows: lasR takes the empty WKT record for the CRS, which then has neither
# code nor WKT: epsg 0, an empty WKT, no keys in the raster; it copies the empty
# WKT record and the key records into the LAS file (V64)
# Deviations: V49: guid and file_source_id, which lasR sets to 0
# [wkt_empty_and_geotiff.las#header:guid,
# wkt_empty_and_geotiff.las#header:file_source_id]; V64: the WKT record of 16
# NULs that lasR copies beside the key records, where lasr-rs reads the CRS from
# the keys and writes their records only (IO-23, IO-26)
# [wkt_empty_and_geotiff.las#records,
# wkt_empty_and_geotiff.las#header:number_of_vlrs,
# wkt_empty_and_geotiff.las#header:offset_to_point_data]; V15: PointSourceID
# above 32767, which lasR clamps
# [wkt_empty_and_geotiff.las#attribute:PointSourceID,
# wkt_empty_and_geotiff.las#points]
pipeline <- reader() + summarise() + write_las(out("wkt_empty_and_geotiff.las")) +
  rasterize(10, "max", ofile = out("wkt_empty_and_geotiff.tif"))
on <- fixture("synthetic", "crs", "wkt_empty_and_geotiff.las")
with <- list(ncores = sequential())
