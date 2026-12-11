# add_extrabytes adds a scaled extra-bytes attribute, edit_attribute fills
# it, write_las writes it.
#
# Covers: add_attribute (ST-5), extra bytes written (IO-26)
# Golden: yes
# Deviations: V17: Height, 12.5 stored as 12 (raw 1200); V25: the WKT record
# (LASF_Projection 2112) lasR adds to the written file
pipeline <- reader() +
  add_extrabytes("int", "Height", "Height in cm", scale = 0.01, offset = 0) +
  edit_attribute(filter = "Z > 975", attribute = "Height", value = 12.5) +
  write_las(out("example_extrabytes.las"))
on <- fixture("lasr", "Example.las")
with <- list(ncores = sequential())
