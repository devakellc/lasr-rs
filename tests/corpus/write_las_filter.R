# write_las with its own filter, on Example.las, to LAZ.
#
# Covers: a writer filter (EN-29), LAZ of format 1 (IO-31)
# Golden: yes
# Deviations: V25: the WKT record (LASF_Projection 2112) lasR adds to the
# written file
pipeline <- reader() +
  write_las(out("example_first.laz"), filter = "ReturnNumber == 1")
on <- fixture("lasr", "Example.laz")
with <- list(ncores = sequential())
