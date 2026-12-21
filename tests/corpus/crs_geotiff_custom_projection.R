# The synthetic file crs/geotiff_custom_projection.las through summarise, write_las and
# rasterize: the CRS each one reports or writes.
#
# Covers: CRS read from user-defined keys on an EPSG geographic base (DM-35,
# DM-36, V41), written to LAS (IO-26) and to GeoTIFF (IO-56)
# Golden: yes
# Shows: lasR reads key 3072 only: the projection of user-defined keys on the
# EPSG geographic CRS 4269 gives epsg 32767 and an empty WKT, as user-defined
# keys do (V41); lasR copies the three key records into the LAS file and writes
# no keys into the raster
# Deviations: V49: guid and file_source_id, which lasR sets to 0
# [geotiff_custom_projection.las#header:guid,
# geotiff_custom_projection.las#header:file_source_id]; V15: PointSourceID above
# 32767, which lasR clamps
# [geotiff_custom_projection.las#attribute:PointSourceID,
# geotiff_custom_projection.las#points]
pipeline <- reader() + summarise() + write_las(out("geotiff_custom_projection.las")) +
  rasterize(10, "max", ofile = out("geotiff_custom_projection.tif"))
on <- fixture("synthetic", "crs", "geotiff_custom_projection.las")
with <- list(ncores = sequential())
