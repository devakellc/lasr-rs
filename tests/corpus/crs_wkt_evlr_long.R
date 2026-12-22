# The synthetic file crs/wkt_evlr_long.las through summarise, write_las and
# rasterize: the CRS each one reports or writes.
#
# Covers: a WKT longer than an ordinary record can hold (DM-35, DM-36, D75),
# written to LAS (IO-26) and to GeoTIFF (IO-56)
# Golden: yes
# Shows: lasR reads the code of a WKT of 70,000 bytes, epsg 26917, and writes
# the first 4,465 bytes of it into an ordinary record
# Deviations: V49: guid and file_source_id, which lasR sets to 0
# [wkt_evlr_long.las#header:guid, wkt_evlr_long.las#header:file_source_id];
# V111: the record of 4,465 bytes that lasR writes, where lasr-rs writes the
# whole WKT into an extended record, which makes the file LAS 1.4, and with it
# the header size, the number of variable-length records and the offset to the
# point data [wkt_evlr_long.las#records,
# wkt_evlr_long.las#header:number_of_vlrs, wkt_evlr_long.las#header:version,
# wkt_evlr_long.las#header:header_size,
# wkt_evlr_long.las#header:offset_to_point_data]; V15: PointSourceID above
# 32767, which lasR clamps [wkt_evlr_long.las#attribute:PointSourceID,
# wkt_evlr_long.las#points]
pipeline <- reader() + summarise() + write_las(out("wkt_evlr_long.las")) +
  rasterize(10, "max", ofile = out("wkt_evlr_long.tif"))
on <- fixture("synthetic", "crs", "wkt_evlr_long.las")
with <- list(ncores = sequential())
