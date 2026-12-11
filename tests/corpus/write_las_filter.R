# write_las with its own filter, on Example.las, to LAZ.
#
# Covers: a writer filter (EN-29), LAZ of format 1 (IO-31)
# Golden: yes
# Deviations: V25: the WKT record lasR adds, and with it bit 4 of the global
# encoding, the number of records and the offset to the point data
# [example_first.laz#records, example_first.laz#header:global_encoding,
# example_first.laz#header:number_of_vlrs,
# example_first.laz#header:offset_to_point_data]
pipeline <- reader() +
  write_las(out("example_first.laz"), filter = "ReturnNumber == 1")
on <- fixture("lasr", "Example.laz")
with <- list(ncores = sequential())
