# write_las one file per chunk on the bcts tiles after a reader filter that
# leaves three of the four chunks without points.
#
# Covers: no point cloud file for an empty chunk (EN-46, ST-9)
# Golden: yes
# Shows: only bcts_4_high.las is written and listed
# Deviations: V25: the WKT record lasR adds, and with it bit 4 of the global
# encoding, the number of records and the offset to the point data
# [bcts_4_high.las#records, bcts_4_high.las#header:global_encoding,
# bcts_4_high.las#header:number_of_vlrs,
# bcts_4_high.las#header:offset_to_point_data]; OQ-17: the liblas copy of the
# WKT record lasR keeps, and the number of records and the offset to the point
# data [bcts_4_high.las#records, bcts_4_high.las#header:number_of_vlrs,
# bcts_4_high.las#header:offset_to_point_data]
pipeline <- reader(filter = "Z > 410") + write_las(out("*_high.las"))
on <- large("lasr", "bcts", paste0("bcts_", 1:4, ".laz"))
with <- list(ncores = sequential())
