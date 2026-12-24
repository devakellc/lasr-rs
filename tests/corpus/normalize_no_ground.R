# transform_with() a triangulation of no point: = changes nothing, and -
# deletes every point.
#
# Covers: points without a value (ST-13)
# Golden: yes
# Deviations: none
tin <- triangulate(filter = "Classification == 9")
pipeline <- reader() + tin + add_extrabytes("double", "ground", "") +
  transform_with(tin, "=", store_in_attribute = "ground") +
  write_las(out("kept.las")) + transform_with(tin) + summarise()
on <- fixture("lasr", "Example.las")
with <- list(ncores = sequential())
