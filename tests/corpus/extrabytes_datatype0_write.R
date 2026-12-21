# write_las of lasR's extra_byte_datatype0.las: an extra-bytes attribute of
# type 0 before a float Amplitude.
#
# Covers: extra bytes of type 0 written (DM-3, IO-23, OQ-28)
# Golden: yes
# Shows: lasR skips the attribute of type 0 when it reads (lasR issue 320,
# v0.23) and writes neither its descriptor nor its 4 bytes: records of 24
# bytes instead of 28, Amplitude kept (V43)
# Deviations: V43: the descriptor of type 0 and its bytes, which lasR drops
# and lasr-rs writes back [datatype0.las#header, datatype0.las#records,
# datatype0.las#points, datatype0.las#extra_bytes]
pipeline <- reader() + write_las(out("datatype0.las"))
on <- fixture("lasr", "extra_byte_datatype0.las")
with <- list(ncores = sequential())
