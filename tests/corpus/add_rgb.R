# add_rgb on a file of format 1, then write_las.
#
# Covers: add_rgb (ST-7), the format chosen by the writer (IO-25)
# Golden: yes
# Deviations: V25: the WKT record (LASF_Projection 2112) lasR adds to the
# written file
pipeline <- reader() + add_rgb() + write_las(out("example_rgb.las"))
on <- fixture("lasr", "Example.las")
with <- list(ncores = sequential())
