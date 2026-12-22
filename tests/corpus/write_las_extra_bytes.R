# write_las of extra_byte.las: extra-bytes attributes are carried.
#
# Covers: extra bytes read and written (DM-3, IO-23)
# Golden: yes
# Shows: a CRS of user-defined GeoTIFF keys is reported with epsg 32767 and an
# empty WKT (V41); no WKT record is written, as IO-26 wants too
# Deviations: V93: the version, LAS 1.2 in lasR and 1.4 in lasr-rs, which
# defines extra bytes, and with it the header size and the offset to the point
# data [extra_byte_copy.las#header:version,
# extra_byte_copy.las#header:header_size,
# extra_byte_copy.las#header:offset_to_point_data]
pipeline <- reader() + write_las(out("extra_byte_copy.las")) + summarise()
on <- fixture("lasr", "extra_byte.las")
with <- list(ncores = sequential())
