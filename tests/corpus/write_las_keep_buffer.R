# write_las of the edge tiles with a buffer of 5 m, buffer points kept.
#
# Covers: keep_buffer (ST-9, DM-23, V2), per-file outputs
# Golden: yes
# Shows: lasR writes a .lax file beside each input (V4); the runner records
# them
# Deviations: OQ-16: guid and file_source_id, which lasR sets to 0
# [east_buffered.las#header:guid, east_buffered.las#header:file_source_id,
# west_buffered.las#header:guid, west_buffered.las#header:file_source_id]
pipeline <- reader() + write_las(out("*_buffered.las"), keep_buffer = TRUE)
on <- fixture("synthetic", "edges", "tiles", c("west.las", "east.las"))
with <- list(ncores = sequential(), buffer = 5)
