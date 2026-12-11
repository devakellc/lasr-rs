# summarise and write_las on lasR's malformed_extrabytes.las.
#
# Covers: a malformed extra-bytes record (IO-24, lasR issue 117)
# Golden: yes
# Deviations: none
pipeline <- reader() + summarise() + write_las(out("malformed_copy.las"))
on <- fixture("lasr", "malformed_extrabytes.las")
with <- list(ncores = sequential())
