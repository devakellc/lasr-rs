# write_las of the bcts tiles cut into 300 m chunks, one LAZ file per chunk.
#
# Covers: per-chunk LAZ (EN-34), chunk names (DM-18), V1
# Golden: yes
# Shows: the liblas copy of the WKT record is kept beside the one lasR writes
# (IO-23)
pipeline <- reader() + write_las(out("*.laz"))
on <- large("lasr", "bcts", paste0("bcts_", 1:4, ".laz"))
with <- list(ncores = concurrent_points(2), chunk = 300)
