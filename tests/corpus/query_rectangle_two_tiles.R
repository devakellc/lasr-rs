# A rectangle that spans bcts_3 and bcts_4, written per chunk with
# {CHUNKNAME}, and summarised.
#
# Covers: reader_rectangles over two files (DM-19, DM-22), {CHUNKNAME}
# (EN-34)
# Golden: yes
# Deviations: V25: the WKT record lasR adds, and with it bit 4 of the global
# encoding, the number of records and the offset to the point data
# [bcts_4_0_rect.laz#records, bcts_4_0_rect.laz#header:global_encoding,
# bcts_4_0_rect.laz#header:number_of_vlrs,
# bcts_4_0_rect.laz#header:offset_to_point_data]; OQ-17: the liblas copy of
# the WKT record lasR keeps, and the number of records and the offset to the
# point data [bcts_4_0_rect.laz#records,
# bcts_4_0_rect.laz#header:number_of_vlrs,
# bcts_4_0_rect.laz#header:offset_to_point_data]
pipeline <- reader_rectangles(885100, 629990, 885120, 630010) +
  write_las(out("{CHUNKNAME}_rect.laz")) + summarise(metrics = "count")
on <- large("lasr", "bcts", paste0("bcts_", 1:4, ".laz"))
with <- list(ncores = sequential())
