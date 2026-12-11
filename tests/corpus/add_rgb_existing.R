# add_rgb on a file that has RGB already: nothing changes.
#
# Covers: add_rgb when R, G, B exist (ST-7)
# Golden: yes
pipeline <- reader() + add_rgb() + write_las(out("pdrf7_rgb.las"))
on <- fixture("synthetic", "formats", "las1.4_pdrf7.las")
with <- list(ncores = sequential())
