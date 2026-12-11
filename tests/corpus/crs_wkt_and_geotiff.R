# The synthetic file crs/wkt_and_geotiff.las through summarise, write_las and
# rasterize: the CRS each one reports or writes.
#
# Covers: CRS read (DM-35, DM-36, V22), written to LAS (IO-26, V25) and to
# GeoTIFF (IO-56)
# Golden: yes
# Deviations: OQ-16: guid and file_source_id of the written header, which lasR
# sets to 0; OQ-18: bit 4 of the global encoding of the written LAS 1.2 file
pipeline <- reader() + summarise() + write_las(out("wkt_and_geotiff.las")) +
  rasterize(10, "max", ofile = out("wkt_and_geotiff.tif"))
on <- fixture("synthetic", "crs", "wkt_and_geotiff.las")
with <- list(ncores = sequential())
