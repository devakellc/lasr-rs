# write_las of the bcts tiles into one LAZ file with a buffer of 20 m.
#
# Covers: buffer points not written (IO-53, DM-23), chunk order in a merged
# file (EN-38)
# Golden: yes
# Deviations: V25: the WKT record lasR adds, and with it bit 4 of the global
# encoding, the number of records and the offset to the point data
# [bcts_merged_buffer.laz#records,
# bcts_merged_buffer.laz#header:global_encoding,
# bcts_merged_buffer.laz#header:number_of_vlrs,
# bcts_merged_buffer.laz#header:offset_to_point_data]; OQ-17: the liblas copy
# of the WKT record lasR keeps, and the number of records and the offset to
# the point data [bcts_merged_buffer.laz#records,
# bcts_merged_buffer.laz#header:number_of_vlrs,
# bcts_merged_buffer.laz#header:offset_to_point_data]
pipeline <- reader() + write_las(out("bcts_merged_buffer.laz"))
on <- large("lasr", "bcts", paste0("bcts_", 1:4, ".laz"))
with <- list(ncores = concurrent_points(2), buffer = 20)
