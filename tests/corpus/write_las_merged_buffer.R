# write_las of the bcts tiles into one LAZ file with a buffer of 20 m.
#
# Covers: buffer points not written (IO-53, DM-23), chunk order in a merged
# file (EN-38)
# Golden: yes
# Deviations: V25: the WKT record (LASF_Projection 2112) lasR adds to the
# written file; OQ-17: the liblas 2112 record lasR copies beside its own WKT
# record
pipeline <- reader() + write_las(out("bcts_merged_buffer.laz"))
on <- large("lasr", "bcts", paste0("bcts_", 1:4, ".laz"))
with <- list(ncores = concurrent_points(2), buffer = 20)
