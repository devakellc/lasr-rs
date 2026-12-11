# remove_attributes removes two attributes, a flag and an unknown name.
#
# Covers: remove_attributes (ST-6), a flag removed (V17), unknown names
# Golden: yes
pipeline <- reader() +
  remove_attributes(c("UserData", "PointSourceID", "Withheld", "Unknown")) +
  write_las(out("example_removed.las"))
on <- fixture("lasr", "Example.las")
with <- list(ncores = sequential())
