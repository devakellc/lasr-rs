# write_las of the bcts tiles into one merged LAZ file.
#
# Covers: merged LAZ (IO-31, EN-38), streaming write
# Golden: yes
# Shows: the liblas copy of the WKT record is kept beside the one lasR writes
# (IO-23)
# Deviations: V25: the WKT record lasR adds, and with it bit 4 of the global
# encoding, the number of records and the offset to the point data
# [bcts_merged.laz#records, bcts_merged.laz#header:global_encoding,
# bcts_merged.laz#header:number_of_vlrs,
# bcts_merged.laz#header:offset_to_point_data]; OQ-17: the liblas copy of the
# WKT record lasR keeps, and the number of records and the offset to the point
# data [bcts_merged.laz#records, bcts_merged.laz#header:number_of_vlrs,
# bcts_merged.laz#header:offset_to_point_data]
pipeline <- reader() + write_las(out("bcts_merged.laz"))
on <- large("lasr", "bcts", paste0("bcts_", 1:4, ".laz"))
with <- list(ncores = concurrent_points(2))
