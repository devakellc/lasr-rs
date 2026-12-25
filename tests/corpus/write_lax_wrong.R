# write_lax without overwrite where the index beside each file is wrong.
#
# Covers: write_lax without overwrite over an index that is not used (ST-37, IO-48)
# Golden: yes
# Deviations: V86: a wrong index is used and points are lost [/0/summary, points.las]
pipeline <- write_lax() + reader_rectangles(
  c(1003.75, 1009.75, 1014, 1019.75), c(2003.75, 2004, 2009.75, 2008.5),
  c(1004.25, 1010.25, 1014.5, 1023), c(2004.25, 2004.25, 2010.25, 2010.75)) +
  summarise() +
  write_las(out("points.las"))
on <- copy("indexes", "wrong_beside", c("dense.laz", "sparse.las"))
with <- list(ncores = sequential())
