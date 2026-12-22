# The synthetic file crs/geotiff_user_defined.las through summarise, write_las and
# rasterize: the CRS each one reports or writes.
#
# Covers: CRS read (DM-35, DM-36, V22), written to LAS (IO-26, V25) and to
# GeoTIFF (IO-56)
# Golden: yes
# Shows: user-defined keys give epsg 32767 and an empty WKT (V41)
# Deviations: V49: guid and file_source_id, which lasR sets to 0
# [geotiff_user_defined.las#header:guid,
# geotiff_user_defined.las#header:file_source_id]; V15: PointSourceID above
# 32767, which lasR clamps [geotiff_user_defined.las#attribute:PointSourceID,
# geotiff_user_defined.las#points]
pipeline <- reader() + summarise() + write_las(out("geotiff_user_defined.las")) +
  rasterize(10, "max", ofile = out("geotiff_user_defined.tif"))
on <- fixture("synthetic", "crs", "geotiff_user_defined.las")
with <- list(ncores = sequential())
