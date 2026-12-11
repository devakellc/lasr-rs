# add_extrabytes adds a scaled extra-bytes attribute, edit_attribute fills
# it, write_las writes it.
#
# Covers: add_attribute (ST-5), extra bytes written (IO-26)
# Golden: yes
pipeline <- reader() +
  add_extrabytes("int", "Height", "Height in cm", scale = 0.01, offset = 0) +
  edit_attribute(filter = "Z > 975", attribute = "Height", value = 12.5) +
  write_las(out("example_extrabytes.las"))
on <- fixture("lasr", "Example.las")
with <- list(ncores = sequential())
