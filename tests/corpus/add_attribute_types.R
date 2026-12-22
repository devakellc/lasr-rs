# add_extrabytes with each data type that the other cases do not use, a value
# set in each, then write_las.
#
# Covers: add_attribute types (ST-5), extra bytes written (DM-3, IO-23)
# Golden: yes
# Deviations: V25: the WKT record lasR adds, and with it bit 4 of the global
# encoding, the number of records and the offset to the point data
# [example_types.las#records, example_types.las#header:global_encoding,
# example_types.las#header:number_of_vlrs,
# example_types.las#header:offset_to_point_data]; V93: the version, LAS 1.2 in
# lasR and 1.4 in lasr-rs, which defines extra bytes, and with it the header
# size and the offset to the point data [example_types.las#header:version,
# example_types.las#header:header_size,
# example_types.las#header:offset_to_point_data]
types <- c("uchar", "char", "ushort", "short", "uint", "uint64", "int64",
           "double")
pipeline <- reader()
for (t in types) {
  pipeline <- pipeline + add_extrabytes(t, paste0("A", t), paste("type", t)) +
    edit_attribute(filter = "Z > 975", attribute = paste0("A", t), value = 7)
}
pipeline <- pipeline + write_las(out("example_types.las"))
on <- fixture("lasr", "Example.las")
with <- list(ncores = sequential())
