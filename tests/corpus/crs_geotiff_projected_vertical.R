# The synthetic file crs/geotiff_projected_vertical.las through summarise, write_las and
# rasterize: the CRS each one reports or writes.
#
# Covers: CRS read (DM-35, DM-36, V22), written to LAS (IO-26, V25) and to
# GeoTIFF (IO-56)
# Golden: yes
# Deviations: V25: the WKT record lasR adds, and with it bit 4 of the global
# encoding, the number of records and the offset to the point data
# [geotiff_projected_vertical.las#records,
# geotiff_projected_vertical.las#header:global_encoding,
# geotiff_projected_vertical.las#header:number_of_vlrs,
# geotiff_projected_vertical.las#header:offset_to_point_data]; OQ-16: guid and
# file_source_id, which lasR sets to 0
# [geotiff_projected_vertical.las#header:guid,
# geotiff_projected_vertical.las#header:file_source_id]; OQ-18: bit 4 of the
# global encoding of a LAS 1.2 file
# [geotiff_projected_vertical.las#header:global_encoding]
pipeline <- reader() + summarise() + write_las(out("geotiff_projected_vertical.las")) +
  rasterize(10, "max", ofile = out("geotiff_projected_vertical.tif"))
on <- fixture("synthetic", "crs", "geotiff_projected_vertical.las")
with <- list(ncores = sequential())
