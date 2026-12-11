# add_rgb on a file of format 1, then write_las.
#
# Covers: add_rgb (ST-7), the format chosen by the writer (IO-25)
# Golden: yes
# Deviations: V25: the WKT record lasR adds, and with it bit 4 of the global
# encoding, the number of records and the offset to the point data
# [example_rgb.las#records, example_rgb.las#header:global_encoding,
# example_rgb.las#header:number_of_vlrs,
# example_rgb.las#header:offset_to_point_data]
pipeline <- reader() + add_rgb() + write_las(out("example_rgb.las"))
on <- fixture("lasr", "Example.las")
with <- list(ncores = sequential())
