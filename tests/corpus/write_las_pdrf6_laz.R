# write_las of las14_pdrf6.laz to LAZ: format 6 through lasR's writer.
#
# Covers: LAZ of format 6 (IO-31), LAS 1.4 headers (IO-26)
# Golden: yes
# Deviations: V25: the WKT record of the written file, which lasR copies with
# a NUL added
pipeline <- reader() + write_las(out("las14_pdrf6_copy.laz"))
on <- fixture("lasr", "las14_pdrf6.laz")
with <- list(ncores = sequential())
