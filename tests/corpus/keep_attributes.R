# keep_attributes keeps X, Y, Z and two attributes.
#
# Covers: keep_attributes (ST-6), its JSON form
# Golden: yes
# Deviations: V25: the WKT record (LASF_Projection 2112) lasR adds to the
# written file
pipeline <- reader() + keep_attributes(c("Intensity", "Classification")) +
  write_las(out("example_kept.las"))
on <- fixture("lasr", "Example.las")
with <- list(ncores = sequential())
