# keep_attributes keeps X, Y, Z and two attributes.
#
# Covers: keep_attributes (ST-6), its JSON form
# Golden: yes
pipeline <- reader() + keep_attributes(c("Intensity", "Classification")) +
  write_las(out("example_kept.las"))
on <- fixture("lasr", "Example.las")
with <- list(ncores = sequential())
