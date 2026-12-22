# add_extrabytes twice with the same name, type, scale and description.
#
# Covers: adding an attribute that exists already (ST-5)
# Golden: yes
# Shows: the second, identical attribute is accepted and changes nothing
# Deviations: V25: the WKT record lasR adds, and with it bit 4 of the global
# encoding, the number of records and the offset to the point data
# [example_height.las#records, example_height.las#header:global_encoding,
# example_height.las#header:number_of_vlrs,
# example_height.las#header:offset_to_point_data]; V93: the version, LAS 1.2
# in lasR and 1.4 in lasr-rs, which defines extra bytes, and with it the
# header size and the offset to the point data
# [example_height.las#header:version, example_height.las#header:header_size,
# example_height.las#header:offset_to_point_data]
pipeline <- reader() +
  add_extrabytes("float", "Height", "Height above ground") +
  add_extrabytes("float", "Height", "Height above ground") +
  write_las(out("example_height.las"))
on <- fixture("lasr", "Example.las")
with <- list(ncores = sequential())
