# The synthetic file crs/geotiff_geographic.las through summarise, write_las and
# rasterize: the CRS each one reports or writes.
#
# Covers: CRS read (DM-35, DM-36, V22), written to LAS (IO-26, V25) and to
# GeoTIFF (IO-56)
# Golden: yes
# Shows: a CRS in key 2048 alone is not read: no CRS in the summary or the
# raster (V22)
# Deviations: V22: crs of the summary (none in lasR) and of the raster (none);
# OQ-16: guid and file_source_id of the written header, which lasR sets to 0
pipeline <- reader() + summarise() + write_las(out("geotiff_geographic.las")) +
  rasterize(10, "max", ofile = out("geotiff_geographic.tif"))
on <- fixture("synthetic", "crs", "geotiff_geographic.las")
with <- list(ncores = sequential())
