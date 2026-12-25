# write_lax on a LAZ file with the index of lasR inside, which stays.
#
# Covers: write_lax with embedded and without overwrite (ST-37)
# Golden: yes
# Deviations: none
pipeline <- write_lax(embedded = TRUE) + reader_rectangles(
  c(1003.75, 1009.75, 1014, 1019.75), c(2003.75, 2004, 2009.75, 2008.5),
  c(1004.25, 1010.25, 1014.5, 1023), c(2004.25, 2004.25, 2010.25, 2010.75)) +
  summarise() +
  write_las(out("points.las"))
on <- copy("indexes", "lasr_inside", c("dense.laz", "sparse.las"))
with <- list(ncores = sequential())
