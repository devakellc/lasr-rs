# write_las of Example.las as LAS 1.4, point format 6.
#
# Covers: version and pdrf of write_las (IO-25)
# Golden: yes
pipeline <- reader() + write_las(out("example_14_6.las"), version = 4, pdrf = 6)
on <- fixture("lasr", "Example.las")
with <- list(ncores = sequential())
