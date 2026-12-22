# The synthetic file crs/geotiff_geographic.las through summarise, write_las and
# rasterize: the CRS each one reports or writes.
#
# Covers: CRS read (DM-35, DM-36, V22), written to LAS (IO-26, V25) and to
# GeoTIFF (IO-56)
# Golden: yes
# Shows: a CRS in key 2048 alone is not read: no CRS in the summary or the
# raster (V22)
# Deviations: V49: guid and file_source_id, which lasR sets to 0
# [geotiff_geographic.las#header:guid,
# geotiff_geographic.las#header:file_source_id]; V15: PointSourceID above 32767,
# which lasR clamps [geotiff_geographic.las#attribute:PointSourceID,
# geotiff_geographic.las#points]
pipeline <- reader() + summarise() + write_las(out("geotiff_geographic.las")) +
  rasterize(10, "max", ofile = out("geotiff_geographic.tif"))
on <- fixture("synthetic", "crs", "geotiff_geographic.las")
with <- list(ncores = sequential())
