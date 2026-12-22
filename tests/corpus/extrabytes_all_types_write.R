# write_las of extrabytes/all_types.las to LAS.
#
# Covers: extra bytes written (DM-3, IO-23, D26)
# Golden: yes
# Shows: since v0.23 lasR skips the descriptors of types 0 and 24 when it
# reads (lasR issue 320) and writes neither them nor their bytes, nor the 5
# bytes that no descriptor covers: 122 bytes per record instead of 136.
# Before, it aborted (std::terminate) while writing them (V43)
# Deviations: V43: the descriptors of types 0 and 24 and the bytes lasR drops,
# which lasr-rs writes back [all_types.las#header, all_types.las#records,
# all_types.las#points, all_types.las#extra_bytes]; V29: return numbers and
# numbers of returns above 7, written as 6 or 7 by lasR
# [all_types.las#attribute:ReturnNumber,
# all_types.las#attribute:NumberOfReturns]; V15: PointSourceID above 32767,
# which lasR clamps [all_types.las#attribute:PointSourceID]; V95: bit 4 of the
# global encoding, which lasR leaves out of a file of formats 6 to 8 without a
# CRS [all_types.las#header:global_encoding]
pipeline <- reader() + write_las(out("all_types.las"))
on <- fixture("synthetic", "extrabytes", "all_types.las")
with <- list(ncores = sequential())
