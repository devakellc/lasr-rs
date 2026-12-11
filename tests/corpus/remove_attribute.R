# remove_attribute removes Intensity before write_las.
#
# Covers: remove_attribute (ST-6), the schema of the written file
# Golden: yes
# Deviations: V25: the WKT record (LASF_Projection 2112) lasR adds to the
# written file
pipeline <- reader() + remove_attribute("Intensity") +
  write_las(out("example_no_intensity.las"))
on <- fixture("lasr", "Example.las")
with <- list(ncores = sequential())
