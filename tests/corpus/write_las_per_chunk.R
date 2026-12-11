# write_las of the bcts tiles cut into 300 m chunks, one LAZ file per chunk.
#
# Covers: per-chunk LAZ (EN-34), chunk names (DM-18), V1
# Golden: yes
# Shows: the liblas copy of the WKT record is kept beside the one lasR writes
# (IO-23)
# Deviations: V1: the points on chunk lines, written in two files
# [bcts_1_3.laz#points, bcts_1_3.laz#header, bcts_2_2.laz#points,
# bcts_2_2.laz#header, bcts_3_1.laz#points, bcts_3_1.laz#header,
# bcts_4_0.laz#points, bcts_4_0.laz#header]; V25: the WKT record lasR adds,
# and with it bit 4 of the global encoding, the number of records and the
# offset to the point data [bcts_1_3.laz#records,
# bcts_1_3.laz#header:global_encoding, bcts_1_3.laz#header:number_of_vlrs,
# bcts_1_3.laz#header:offset_to_point_data, bcts_2_2.laz#records,
# bcts_2_2.laz#header:global_encoding, bcts_2_2.laz#header:number_of_vlrs,
# bcts_2_2.laz#header:offset_to_point_data, bcts_3_1.laz#records,
# bcts_3_1.laz#header:global_encoding, bcts_3_1.laz#header:number_of_vlrs,
# bcts_3_1.laz#header:offset_to_point_data, bcts_4_0.laz#records,
# bcts_4_0.laz#header:global_encoding, bcts_4_0.laz#header:number_of_vlrs,
# bcts_4_0.laz#header:offset_to_point_data]; OQ-17: the liblas copy of the WKT
# record lasR keeps, and the number of records and the offset to the point
# data [bcts_1_3.laz#records, bcts_1_3.laz#header:number_of_vlrs,
# bcts_1_3.laz#header:offset_to_point_data, bcts_2_2.laz#records,
# bcts_2_2.laz#header:number_of_vlrs,
# bcts_2_2.laz#header:offset_to_point_data, bcts_3_1.laz#records,
# bcts_3_1.laz#header:number_of_vlrs,
# bcts_3_1.laz#header:offset_to_point_data, bcts_4_0.laz#records,
# bcts_4_0.laz#header:number_of_vlrs,
# bcts_4_0.laz#header:offset_to_point_data]
pipeline <- reader() + write_las(out("*.laz"))
on <- large("lasr", "bcts", paste0("bcts_", 1:4, ".laz"))
with <- list(ncores = concurrent_points(2), chunk = 300)
