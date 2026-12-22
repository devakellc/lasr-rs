# The synthetic file crs/wkt_vlr.las through summarise, write_las and
# rasterize: the CRS each one reports or writes.
#
# Covers: CRS read (DM-35, DM-36, V22), written to LAS (IO-26, V25) and to
# GeoTIFF (IO-56)
# Golden: yes
# Deviations: V49: guid and file_source_id, which lasR sets to 0
# [wkt_vlr.las#header:guid, wkt_vlr.las#header:file_source_id]; V59: the
# version, LAS 1.2 in lasR and 1.4 in lasr-rs, since a file of format 1 holds a
# WKT record only in LAS 1.4, and with it the header size and the offset to the
# point data [wkt_vlr.las#header:version, wkt_vlr.las#header:header_size,
# wkt_vlr.las#header:offset_to_point_data]; V15: PointSourceID above 32767,
# which lasR clamps [wkt_vlr.las#attribute:PointSourceID, wkt_vlr.las#points]
pipeline <- reader() + summarise() + write_las(out("wkt_vlr.las")) +
  rasterize(10, "max", ofile = out("wkt_vlr.tif"))
on <- fixture("synthetic", "crs", "wkt_vlr.las")
with <- list(ncores = sequential())
