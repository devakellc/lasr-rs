# spikefree() of 2 m with a height_buffer of 4 and a freeze_distance of 3, on
# the cloud of spikefree_distinct, whose heights all differ.
#
# Covers: height_buffer and freeze_distance of spikefree (ST-16)
# Golden: yes
# Deviations: none
pipeline <- reader() +
  spikefree(2, freeze_distance = 3, height_buffer = 4, ofile = out("spikefree.tif"))
on <- fixture("heights", "topography.laz")
with <- list(ncores = sequential())
