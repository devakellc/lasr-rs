# add_extrabytes twice with the same name, type, scale and description.
#
# Covers: adding an attribute that exists already (ST-5)
# Golden: yes
# Shows: the second, identical attribute is accepted and changes nothing
# Deviations: V25: the WKT record (LASF_Projection 2112) lasR adds to the
# written file
pipeline <- reader() +
  add_extrabytes("float", "Height", "Height above ground") +
  add_extrabytes("float", "Height", "Height above ground") +
  write_las(out("example_height.las"))
on <- fixture("lasr", "Example.las")
with <- list(ncores = sequential())
