# summarise and write_las on lasR's malformed_extrabytes.las.
#
# Covers: a malformed extra-bytes record (IO-24, lasR issue 117)
# Golden: yes
# Deviations: V93: the version, LAS 1.2 in lasR and 1.4 in lasr-rs, which
# defines extra bytes, and with it the header size and the offset to the point
# data [malformed_copy.las#header:version,
# malformed_copy.las#header:header_size,
# malformed_copy.las#header:offset_to_point_data]
pipeline <- reader() + summarise() + write_las(out("malformed_copy.las"))
on <- fixture("lasr", "malformed_extrabytes.las")
with <- list(ncores = sequential())
