# local_maximum() that marks the tops in an attribute.
#
# Covers: store_in_attribute (ST-31)
# Golden: yes
# Deviations: none
pipeline <- reader() + add_extrabytes("int", "top", "tree tops") +
  local_maximum(10, ofile = out("tops.geojson"), store_in_attribute = "top") +
  write_las(out("stored.laz"))
on <- large("lasr", "MixedConifer.las")
with <- list(ncores = sequential())
