# hag(): the height above ground in an attribute, on 80 by 80 m of
# Topography.las, and the height of the ground in another. HAG, an integer of
# scale 1, takes the scale of Z, 0.00025 (ST-13).
#
# Covers: store_in_attribute, the operators - and = (ST-13)
# Golden: yes
# Deviations: V329: the last digits of the heights of the ground, by less than
# 10^-9 m but for one point, 0.09 mm beside a triangle whose plane lasR takes,
# by 5 * 10^-6 m [hag.laz#attribute:ground, hag.laz#extra_bytes,
# hag.laz#points]; V25: the WKT record lasR adds, and with it bit 4 of the
# global encoding, the number of records and the offset to the point data
# [hag.laz#records, hag.laz#header:global_encoding,
# hag.laz#header:number_of_vlrs, hag.laz#header:offset_to_point_data]; V93:
# the version, LAS 1.2 in lasR and 1.4 in lasr-rs, which defines extra bytes,
# and with it the header size and the offset to the point data
# [hag.laz#header:version, hag.laz#header:header_size,
# hag.laz#header:offset_to_point_data]
tin <- triangulate(filter = keep_ground_and_water())
pipeline <- reader_rectangles(273410, 5274410, 273490, 5274490) + tin +
  add_extrabytes("int", "HAG", "Height above ground") +
  add_extrabytes("double", "ground", "Height of the ground") +
  transform_with(tin, store_in_attribute = "HAG") +
  transform_with(tin, "=", store_in_attribute = "ground") +
  write_las(out("hag.laz"))
on <- large("lasr", "Topography.las")
with <- list(ncores = sequential())
