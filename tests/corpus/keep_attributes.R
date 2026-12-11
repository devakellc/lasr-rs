# keep_attributes keeps X, Y, Z and two attributes.
#
# Covers: keep_attributes (ST-6), its JSON form
# Golden: yes
# Deviations: V25: the WKT record lasR adds, and with it bit 4 of the global
# encoding, the number of records and the offset to the point data
# [example_kept.las#records, example_kept.las#header:global_encoding,
# example_kept.las#header:number_of_vlrs,
# example_kept.las#header:offset_to_point_data]
pipeline <- reader() + keep_attributes(c("Intensity", "Classification")) +
  write_las(out("example_kept.las"))
on <- fixture("lasr", "Example.las")
with <- list(ncores = sequential())
