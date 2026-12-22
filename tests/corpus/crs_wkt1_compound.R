# The synthetic file crs/wkt1_compound.las through summarise, write_las and
# rasterize: the CRS each one reports or writes.
#
# Covers: CRS read (DM-35, DM-36, V22), written to LAS (IO-26, V25) and to
# GeoTIFF (IO-56)
# Golden: yes
# Deviations: V49: guid and file_source_id, which lasR sets to 0
# [wkt1_compound.las#header:guid, wkt1_compound.las#header:file_source_id]; V59:
# the version, LAS 1.2 in lasR and 1.4 in lasr-rs, since a file of format 1
# holds a WKT record only in LAS 1.4, and with it the header size and the offset
# to the point data [wkt1_compound.las#header:version,
# wkt1_compound.las#header:header_size,
# wkt1_compound.las#header:offset_to_point_data]; V15: PointSourceID above
# 32767, which lasR clamps [wkt1_compound.las#attribute:PointSourceID,
# wkt1_compound.las#points]
pipeline <- reader() + summarise() + write_las(out("wkt1_compound.las")) +
  rasterize(10, "max", ofile = out("wkt1_compound.tif"))
on <- fixture("synthetic", "crs", "wkt1_compound.las")
with <- list(ncores = sequential())
