# write_las of the bcts tiles into one merged LAZ file.
#
# Covers: merged LAZ (IO-31, EN-38), streaming write
# Golden: yes
# Shows: the liblas copy of the WKT record is kept beside the one lasR writes
# (IO-23)
# Deviations: V25: the WKT record (LASF_Projection 2112) lasR adds to the
# written file; OQ-17: the liblas 2112 record lasR copies beside its own WKT
# record
pipeline <- reader() + write_las(out("bcts_merged.laz"))
on <- large("lasr", "bcts", paste0("bcts_", 1:4, ".laz"))
with <- list(ncores = concurrent_points(2))
