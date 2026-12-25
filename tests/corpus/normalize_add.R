# transform_with() a triangulation with the operator +: the height of the ground
# is added to that of each point.
#
# Covers: the operator + of transform_with (ST-13)
# Golden: yes
# Deviations: V25: the WKT record lasR adds, and with it bit 4 of the global
# encoding, the number of records and the offset to the point data
# [added.laz#records, added.laz#header:global_encoding,
# added.laz#header:number_of_vlrs, added.laz#header:offset_to_point_data]
tin <- triangulate(filter = keep_ground_and_water())
pipeline <- reader_rectangles(273410, 5274410, 273490, 5274490) + tin +
  transform_with(tin, "+") + write_las(out("added.laz"))
on <- large("lasr", "Topography.las")
with <- list(ncores = sequential())
