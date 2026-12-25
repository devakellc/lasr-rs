# transform_with() a triangulation of no point: = changes nothing, and -
# deletes every point.
#
# Covers: points without a value (ST-13)
# Golden: yes
# Deviations: V25: the WKT record lasR adds, and with it bit 4 of the global
# encoding, the number of records and the offset to the point data
# [kept.las#records, kept.las#header:global_encoding,
# kept.las#header:number_of_vlrs, kept.las#header:offset_to_point_data]; V93:
# the version, LAS 1.2 in lasR and 1.4 in lasr-rs, which defines extra bytes,
# and with it the header size and the offset to the point data
# [kept.las#header:version, kept.las#header:header_size,
# kept.las#header:offset_to_point_data]
tin <- triangulate(filter = "Classification == 9")
pipeline <- reader() + tin + add_extrabytes("double", "ground", "") +
  transform_with(tin, "=", store_in_attribute = "ground") +
  write_las(out("kept.las")) + transform_with(tin) + summarise()
on <- fixture("lasr", "Example.las")
with <- list(ncores = sequential())
