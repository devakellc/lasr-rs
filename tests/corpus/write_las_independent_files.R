# write_las one file per input with independent_files on the edge tiles.
#
# Covers: independent_files with per-file outputs (EN-6), V13
# Golden: yes
# Deviations: OQ-16: guid and file_source_id, which lasR sets to 0
# [east_alone.las#header:guid, east_alone.las#header:file_source_id,
# west_alone.las#header:guid, west_alone.las#header:file_source_id]
pipeline <- reader() + write_las(out("*_alone.las"))
on <- fixture("synthetic", "edges", "tiles", c("west.las", "east.las"))
with <- list(ncores = sequential(), independent_files = TRUE)
