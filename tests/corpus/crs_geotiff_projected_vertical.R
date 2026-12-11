# The synthetic file crs/geotiff_projected_vertical.las through summarise, write_las and
# rasterize: the CRS each one reports or writes.
#
# Covers: CRS read (DM-35, DM-36, V22), written to LAS (IO-26, V25) and to
# GeoTIFF (IO-56)
# Golden: yes
# Deviations: V22: the vertical part (key 4096) of the CRS of the summary and
# the raster; V30: crs.wkt of the summary, which lasR makes with GDAL from the
# EPSG code; V25: the WKT record (LASF_Projection 2112) lasR adds to the
# written file; OQ-16: guid and file_source_id of the written header, which
# lasR sets to 0; OQ-18: bit 4 of the global encoding of the written LAS 1.2
# file
pipeline <- reader() + summarise() + write_las(out("geotiff_projected_vertical.las")) +
  rasterize(10, "max", ofile = out("geotiff_projected_vertical.tif"))
on <- fixture("synthetic", "crs", "geotiff_projected_vertical.las")
with <- list(ncores = sequential())
