# transform_with() a triangulation with the operator +: the height of the ground
# is added to that of each point.
#
# Covers: the operator + of transform_with (ST-13)
# Golden: yes
# Deviations: none
tin <- triangulate(filter = keep_ground_and_water())
pipeline <- reader_rectangles(273410, 5274410, 273490, 5274490) + tin +
  transform_with(tin, "+") + write_las(out("added.laz"))
on <- large("lasr", "Topography.las")
with <- list(ncores = sequential())
