# remove_attribute removes Intensity before write_las.
#
# Covers: remove_attribute (ST-6), the schema of the written file
# Golden: yes
# Deviations: V25: the WKT record lasR adds, and with it bit 4 of the global
# encoding, the number of records and the offset to the point data
# [example_no_intensity.las#records,
# example_no_intensity.las#header:global_encoding,
# example_no_intensity.las#header:number_of_vlrs,
# example_no_intensity.las#header:offset_to_point_data]
pipeline <- reader() + remove_attribute("Intensity") +
  write_las(out("example_no_intensity.las"))
on <- fixture("lasr", "Example.las")
with <- list(ncores = sequential())
