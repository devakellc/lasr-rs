# A rectangle that spans bcts_3 and bcts_4, written per chunk with
# {CHUNKNAME}, and summarised.
#
# Covers: reader_rectangles over two files (DM-19, DM-22), {CHUNKNAME}
# (EN-34)
# Golden: yes
# Deviations: V30: crs.wkt of the summary, which lasR makes with GDAL from the
# EPSG code; V25: the WKT record (LASF_Projection 2112) lasR adds to the
# written file; OQ-17: the liblas 2112 record lasR copies beside its own WKT
# record
pipeline <- reader_rectangles(885100, 629990, 885120, 630010) +
  write_las(out("{CHUNKNAME}_rect.laz")) + summarise(metrics = "count")
on <- large("lasr", "bcts", paste0("bcts_", 1:4, ".laz"))
with <- list(ncores = sequential())
