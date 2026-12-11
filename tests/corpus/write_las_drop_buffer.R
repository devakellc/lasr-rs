# write_las of the edge tiles with a buffer of 5 m, buffer points dropped.
#
# Covers: write_las without keep_buffer (ST-9, DM-23, V13)
# Golden: yes
# Shows: 121 points in each file, 242 for 225 (V13); lasR writes a .lax file
# beside each input (V4)
pipeline <- reader() + write_las(out("*_core.las"))
on <- fixture("synthetic", "edges", "tiles", c("west.las", "east.las"))
with <- list(ncores = sequential(), buffer = 5)
