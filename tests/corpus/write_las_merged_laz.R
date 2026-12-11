# write_las of the bcts tiles into one merged LAZ file.
#
# Covers: merged LAZ (IO-31, EN-38), streaming write
# Golden: yes
# Shows: the liblas copy of the WKT record is kept beside the one lasR writes
# (IO-23)
pipeline <- reader() + write_las(out("bcts_merged.laz"))
on <- large("lasr", "bcts", paste0("bcts_", 1:4, ".laz"))
with <- list(ncores = concurrent_points(2))
