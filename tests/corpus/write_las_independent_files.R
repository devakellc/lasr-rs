# write_las one file per input with independent_files on the edge tiles.
#
# Covers: independent_files with per-file outputs (EN-6), V13
# Golden: yes
pipeline <- reader() + write_las(out("*_alone.las"))
on <- fixture("synthetic", "edges", "tiles", c("west.las", "east.las"))
with <- list(ncores = sequential(), independent_files = TRUE)
