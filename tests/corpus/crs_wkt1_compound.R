# The synthetic file crs/wkt1_compound.las through summarise, write_las and
# rasterize: the CRS each one reports or writes.
#
# Covers: CRS read (DM-35, DM-36, V22), written to LAS (IO-26, V25) and to
# GeoTIFF (IO-56)
# Golden: yes
# Deviations: OQ-16: guid and file_source_id, which lasR sets to 0
# [wkt1_compound.las#header:guid, wkt1_compound.las#header:file_source_id];
# OQ-18: bit 4 of the global encoding of a LAS 1.2 file
# [wkt1_compound.las#header:global_encoding]
pipeline <- reader() + summarise() + write_las(out("wkt1_compound.las")) +
  rasterize(10, "max", ofile = out("wkt1_compound.tif"))
on <- fixture("synthetic", "crs", "wkt1_compound.las")
with <- list(ncores = sequential())
