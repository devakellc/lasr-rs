# add_rgb on a file of format 1, edit_attribute sets R to 300, write_las.
#
# Covers: the type of the attributes add_rgb creates (ST-7, DM-2), ST-4
# Golden: yes
# Shows: R, G, B are created as 16-bit signed integers with a scale of 0: R is
# written 0, not 300 (V38)
# Deviations: V38: R of every point, 0 in lasR's file instead of 300; V25: the
# WKT record (LASF_Projection 2112) lasR adds to the written file
pipeline <- reader() + add_rgb() +
  edit_attribute(attribute = "R", value = 300) +
  write_las(out("example_rgb_edited.las"))
on <- fixture("lasr", "Example.las")
with <- list(ncores = sequential())
