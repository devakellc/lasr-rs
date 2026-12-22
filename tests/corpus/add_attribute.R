# add_extrabytes adds a scaled extra-bytes attribute, edit_attribute fills
# it, write_las writes it.
#
# Covers: add_attribute (ST-5), extra bytes written (IO-23, DM-3)
# Golden: yes
# Deviations: V17: Height, 12.5 stored as 12 (raw 1200)
# [example_extrabytes.las#attribute:Height,
# example_extrabytes.las#extra_bytes, example_extrabytes.las#points]; V25: the
# WKT record lasR adds, and with it bit 4 of the global encoding, the number
# of records and the offset to the point data [example_extrabytes.las#records,
# example_extrabytes.las#header:global_encoding,
# example_extrabytes.las#header:number_of_vlrs,
# example_extrabytes.las#header:offset_to_point_data]; V93: the version, LAS
# 1.2 in lasR and 1.4 in lasr-rs, which defines extra bytes, and with it the
# header size and the offset to the point data
# [example_extrabytes.las#header:version,
# example_extrabytes.las#header:header_size,
# example_extrabytes.las#header:offset_to_point_data]
pipeline <- reader() +
  add_extrabytes("int", "Height", "Height in cm", scale = 0.01, offset = 0) +
  edit_attribute(filter = "Z > 975", attribute = "Height", value = 12.5) +
  write_las(out("example_extrabytes.las"))
on <- fixture("lasr", "Example.las")
with <- list(ncores = sequential())
