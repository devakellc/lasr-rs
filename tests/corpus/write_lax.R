# write_lax beside copies of a LAZ and a LAS file without an index, which the same
# run then reads by it. Four rectangles: in one cell of the index, over two, over two others, and over
# the edge between the two files.
#
# Covers: write_lax (ST-37), an index made (IO-71) and read (IO-48)
# Golden: yes
# Deviations: none
pipeline <- write_lax() + reader_rectangles(
  c(1003.75, 1009.75, 1014, 1019.75), c(2003.75, 2004, 2009.75, 2008.5),
  c(1004.25, 1010.25, 1014.5, 1023), c(2004.25, 2004.25, 2010.25, 2010.75)) +
  summarise() +
  write_las(out("points.las"))
on <- copy("indexes", "plain", c("dense.laz", "sparse.las"))
with <- list(ncores = sequential())
