# write_las of the edge tiles with a buffer of 5 m, buffer points dropped.
#
# Covers: write_las without keep_buffer (ST-9, DM-23, V13)
# Golden: yes
# Shows: 121 points in each file, 242 for 225 (V13); lasR writes a .lax file
# beside each input (V4)
# Deviations: V13: the points of the other tile inside the closed box, written
# in both files (121 each); OQ-16: guid and file_source_id of the written
# header, which lasR sets to 0
pipeline <- reader() + write_las(out("*_core.las"))
on <- fixture("synthetic", "edges", "tiles", c("west.las", "east.las"))
with <- list(ncores = sequential(), buffer = 5)
