# write_las of the bcts tiles cut into 300 m chunks, into one LAZ file.
#
# Covers: by-grid chunks in a merged file (EN-38, DM-21, V1)
# Golden: yes
# Deviations: V1: the points on chunk lines, written twice
# [bcts_merged_chunks.laz#points, bcts_merged_chunks.laz#header]; V25: the WKT
# record lasR adds, and with it bit 4 of the global encoding, the number of
# records and the offset to the point data [bcts_merged_chunks.laz#records,
# bcts_merged_chunks.laz#header:global_encoding,
# bcts_merged_chunks.laz#header:number_of_vlrs,
# bcts_merged_chunks.laz#header:offset_to_point_data]; OQ-17: the liblas copy
# of the WKT record lasR keeps, and the number of records and the offset to
# the point data [bcts_merged_chunks.laz#records,
# bcts_merged_chunks.laz#header:number_of_vlrs,
# bcts_merged_chunks.laz#header:offset_to_point_data]
pipeline <- reader() + write_las(out("bcts_merged_chunks.laz"))
on <- large("lasr", "bcts", paste0("bcts_", 1:4, ".laz"))
with <- list(ncores = concurrent_points(2), chunk = 300)
