# write_las of extrabytes/all_types.las to LAS: lasR aborts.
#
# Covers: extra bytes written (DM-3, IO-26)
# Expect: crash, signal 6
# Shows: lasR aborts (std::terminate) while writing these extra bytes
# Deviations: V43: lasR aborts, lasr-rs writes the file [all_types.las]
pipeline <- reader() + write_las(out("all_types.las"))
on <- fixture("synthetic", "extrabytes", "all_types.las")
with <- list(ncores = sequential())
