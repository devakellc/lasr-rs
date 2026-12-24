# remove_attributes removes two attributes, a flag and an unknown name.
#
# Covers: remove_attributes (ST-6), a flag removed (V17), unknown names
# Golden: yes
# Deviations: V25: the WKT record lasR adds, and with it bit 4 of the global
# encoding, the number of records and the offset to the point data
# [example_removed.las#records, example_removed.las#header:global_encoding,
# example_removed.las#header:number_of_vlrs,
# example_removed.las#header:offset_to_point_data]; V17: every flag of the
# byte of Withheld removed, of which ScanDirectionFlag and EdgeOfFlightline
# are set in the source [example_removed.las#attribute:ScanDirectionFlag,
# example_removed.las#attribute:EdgeOfFlightline, example_removed.las#points]
pipeline <- reader() +
  remove_attributes(c("UserData", "PointSourceID", "Withheld", "Unknown")) +
  write_las(out("example_removed.las"))
on <- fixture("lasr", "Example.las")
with <- list(ncores = sequential())
