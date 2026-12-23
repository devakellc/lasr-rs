# write_las of lasR's extra_byte_deprecated.las: an extra-bytes attribute of
# the deprecated type 13 before a float Amplitude.
#
# Covers: extra bytes of a deprecated type written (DM-3, IO-23, D26)
# Golden: yes
# Shows: lasR skips the attribute of type 13 when it reads (lasR issue 320,
# v0.23), with a warning, and writes neither its descriptor nor its 4 bytes:
# records of 24 bytes instead of 28, Amplitude kept (V43)
# Deviations: V43: the descriptor of type 13 and its bytes, which lasR drops
# and lasr-rs writes back [deprecated.las#header, deprecated.las#records,
# deprecated.las#points, deprecated.las#extra_bytes]; V93: the version, LAS
# 1.2 in lasR and 1.4 in lasr-rs, which defines extra bytes, and with it the
# header size and the offset to the point data [deprecated.las#header:version,
# deprecated.las#header:header_size,
# deprecated.las#header:offset_to_point_data]
pipeline <- reader() + write_las(out("deprecated.las"))
on <- fixture("lasr", "extra_byte_deprecated.las")
with <- list(ncores = sequential())
