# The synthetic file crs/wkt_bytes_after_nul.las through summarise, write_las and
# rasterize: the CRS each one reports or writes.
#
# Covers: a WKT record read up to its first NUL (DM-35), written to LAS (IO-26)
# and to GeoTIFF (IO-56)
# Golden: yes
# Shows: lasR takes the record up to its first NUL (strnlen): epsg 26917, the
# WKT of 26917, and a WKT record of those bytes and one NUL in the LAS file
# Deviations: V49: guid and file_source_id, which lasR sets to 0
# [wkt_bytes_after_nul.las#header:guid,
# wkt_bytes_after_nul.las#header:file_source_id]; V59: the version, LAS 1.2 in
# lasR and 1.4 in lasr-rs, since a file of format 1 holds a WKT record only in
# LAS 1.4, and with it the header size and the offset to the point data
# [wkt_bytes_after_nul.las#header:version,
# wkt_bytes_after_nul.las#header:header_size,
# wkt_bytes_after_nul.las#header:offset_to_point_data]; V15: PointSourceID above
# 32767, which lasR clamps [wkt_bytes_after_nul.las#attribute:PointSourceID,
# wkt_bytes_after_nul.las#points]
pipeline <- reader() + summarise() + write_las(out("wkt_bytes_after_nul.las")) +
  rasterize(10, "max", ofile = out("wkt_bytes_after_nul.tif"))
on <- fixture("synthetic", "crs", "wkt_bytes_after_nul.las")
with <- list(ncores = sequential())
