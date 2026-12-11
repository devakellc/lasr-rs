# add_extrabytes twice with the same name and two types: lasR refuses the
# second.
#
# Covers: adding an attribute that exists already with another type (ST-5)
# Expect: error, "Cannot add a second attribute 'Height'"
# Deviations: none
pipeline <- reader() +
  add_extrabytes("float", "Height", "Height above ground") +
  add_extrabytes("int", "Height", "Height above ground") +
  write_las(out("example_height.las"))
on <- fixture("lasr", "Example.las")
with <- list(ncores = sequential())
