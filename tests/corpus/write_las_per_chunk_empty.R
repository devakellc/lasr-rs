# write_las one file per chunk on the bcts tiles after a reader filter that
# leaves three of the four chunks without points.
#
# Covers: no point cloud file for an empty chunk (EN-46, ST-9)
# Golden: yes
# Shows: only bcts_4_high.las is written and listed
pipeline <- reader(filter = "Z > 410") + write_las(out("*_high.las"))
on <- large("lasr", "bcts", paste0("bcts_", 1:4, ".laz"))
with <- list(ncores = sequential())
