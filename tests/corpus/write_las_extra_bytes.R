# write_las of extra_byte.las: extra-bytes attributes are carried.
#
# Covers: extra bytes read and written (DM-3, IO-26)
# Golden: yes
# Shows: a CRS of user-defined GeoTIFF keys is reported with epsg 32767 and an
# empty WKT, and no WKT record is written (V25)
# Deviations: V41: crs.epsg of the summary, 32767 in lasR
pipeline <- reader() + write_las(out("extra_byte_copy.las")) + summarise()
on <- fixture("lasr", "extra_byte.las")
with <- list(ncores = sequential())
