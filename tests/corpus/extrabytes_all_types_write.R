# write_las of extrabytes/all_types.las to LAS.
#
# Covers: extra bytes written (DM-3, IO-23, OQ-28)
# Golden: yes
# Shows: since v0.23 lasR skips the descriptors of types 0 and 24 when it
# reads (lasR issue 320) and writes neither them nor their bytes, nor the 5
# bytes that no descriptor covers: 122 bytes per record instead of 136.
# Before, it aborted (std::terminate) while writing them (V43)
# Deviations: V43: the descriptors of types 0 and 24 and the bytes lasR drops,
# which lasr-rs writes back [all_types.las#header, all_types.las#records,
# all_types.las#points, all_types.las#extra_bytes]
pipeline <- reader() + write_las(out("all_types.las"))
on <- fixture("synthetic", "extrabytes", "all_types.las")
with <- list(ncores = sequential())
