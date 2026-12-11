# write_las of the bcts tiles cut into 300 m chunks, into one LAZ file.
#
# Covers: by-grid chunks in a merged file (EN-38, DM-21, V1)
# Golden: yes
# Deviations: V1: the points on chunk lines, written twice; V25: the WKT
# record (LASF_Projection 2112) lasR adds to the written file; OQ-17: the
# liblas 2112 record lasR copies beside its own WKT record
pipeline <- reader() + write_las(out("bcts_merged_chunks.laz"))
on <- large("lasr", "bcts", paste0("bcts_", 1:4, ".laz"))
with <- list(ncores = concurrent_points(2), chunk = 300)
