# hag(): the height above ground in an attribute, on 80 by 80 m of
# Topography.las, and the height of the ground in another. HAG, an integer of
# scale 1, takes the scale of Z, 0.00025 (ST-13).
#
# Covers: store_in_attribute, the operators - and = (ST-13)
# Golden: yes
# Deviations: none
tin <- triangulate(filter = keep_ground_and_water())
pipeline <- reader_rectangles(273410, 5274410, 273490, 5274490) + tin +
  add_extrabytes("int", "HAG", "Height above ground") +
  add_extrabytes("double", "ground", "Height of the ground") +
  transform_with(tin, store_in_attribute = "HAG") +
  transform_with(tin, "=", store_in_attribute = "ground") +
  write_las(out("hag.laz"))
on <- large("lasr", "Topography.las")
with <- list(ncores = sequential())
