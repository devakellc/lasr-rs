# A circle that spans bcts_2 and bcts_3, written per chunk with *, and
# summarised.
#
# Covers: a query whose chunk has two main files (DM-19, DM-22), * in a
# per-chunk name for a query (EN-34)
# Golden: yes
# Deviations: V30: crs.wkt of the summary, which lasR makes with GDAL from the
# EPSG code; V25: the WKT record (LASF_Projection 2112) lasR adds to the
# written file; OQ-17: the liblas 2112 record lasR copies beside its own WKT
# record
pipeline <- reader_circles(885120, 629700, 12) +
  write_las(out("*_circle.laz")) + summarise(metrics = "count")
on <- large("lasr", "bcts", paste0("bcts_", 1:4, ".laz"))
with <- list(ncores = sequential())
