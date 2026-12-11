# write_las of the whole ept-test-multi dataset into one LAZ file.
#
# Covers: EPT source written whole (IO-37 to IO-42), points outside the
# bounds of ept.json (DM-24, V28)
# Golden: yes
# Shows: the 73,403 points are written: with buffer 0 write_las keeps buffer
# points (V2)
# Deviations: V32: the WKT record; OQ-17: the liblas 2112 record lasR copies
# beside its own WKT record
pipeline <- reader() + write_las(out("ept_whole.laz"))
on <- fixture("lasr", "ept-test-multi", "ept.json")
with <- list(ncores = sequential())
