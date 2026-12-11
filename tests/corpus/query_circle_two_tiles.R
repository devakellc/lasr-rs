# A circle that spans bcts_2 and bcts_3, written per chunk with *, and
# summarised.
#
# Covers: a query whose chunk has two main files (DM-19, DM-22), * in a
# per-chunk name for a query (EN-34)
# Golden: yes
# Deviations: V25: the WKT record lasR adds, and with it bit 4 of the global
# encoding, the number of records and the offset to the point data
# [bcts_3_0_circle.laz#records, bcts_3_0_circle.laz#header:global_encoding,
# bcts_3_0_circle.laz#header:number_of_vlrs,
# bcts_3_0_circle.laz#header:offset_to_point_data]; OQ-17: the liblas copy of
# the WKT record lasR keeps, and the number of records and the offset to the
# point data [bcts_3_0_circle.laz#records,
# bcts_3_0_circle.laz#header:number_of_vlrs,
# bcts_3_0_circle.laz#header:offset_to_point_data]
pipeline <- reader_circles(885120, 629700, 12) +
  write_las(out("*_circle.laz")) + summarise(metrics = "count")
on <- large("lasr", "bcts", paste0("bcts_", 1:4, ".laz"))
with <- list(ncores = sequential())
