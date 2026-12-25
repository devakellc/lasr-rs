# The rectangles of write_lax through the index that lasr-rs put into the LAZ file:
# the golden files are what lasR reads with it.
#
# Covers: an index of lasr-rs inside a LAZ file, read by lasR (IO-71)
# Golden: yes
# Deviations: none
pipeline <- reader_rectangles(
  c(1003.75, 1009.75, 1014, 1019.75), c(2003.75, 2004, 2009.75, 2008.5),
  c(1004.25, 1010.25, 1014.5, 1023), c(2004.25, 2004.25, 2010.25, 2010.75)) +
  summarise() +
  write_las(out("points.las"))
on <- fixture("indexes", "own_inside", c("dense.laz", "sparse.las"))
with <- list(ncores = sequential())
