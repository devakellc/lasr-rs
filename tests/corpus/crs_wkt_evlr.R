# The synthetic file crs/wkt_evlr.las through summarise, write_las and
# rasterize: the CRS each one reports or writes.
#
# Covers: CRS read (DM-35, DM-36, V22), written to LAS (IO-26, V25) and to
# GeoTIFF (IO-56)
# Golden: yes
# Deviations: OQ-16: guid and file_source_id, which lasR sets to 0
# [wkt_evlr.las#header:guid, wkt_evlr.las#header:file_source_id]; OQ-18: bit 4
# of the global encoding of a LAS 1.2 file
# [wkt_evlr.las#header:global_encoding]
pipeline <- reader() + summarise() + write_las(out("wkt_evlr.las")) +
  rasterize(10, "max", ofile = out("wkt_evlr.tif"))
on <- fixture("synthetic", "crs", "wkt_evlr.las")
with <- list(ncores = sequential())
