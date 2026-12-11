# write_las one file per chunk on the bcts tiles after a reader filter that
# leaves three of the four chunks without points.
#
# Covers: no point cloud file for an empty chunk (EN-46, ST-9)
# Golden: yes
# Shows: only bcts_4_high.las is written and listed
# Deviations: V25: the WKT record (LASF_Projection 2112) lasR adds to the
# written file; OQ-17: the liblas 2112 record lasR copies beside its own WKT
# record
pipeline <- reader(filter = "Z > 410") + write_las(out("*_high.las"))
on <- large("lasr", "bcts", paste0("bcts_", 1:4, ".laz"))
with <- list(ncores = sequential())
