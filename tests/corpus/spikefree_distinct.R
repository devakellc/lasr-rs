# spikefree() of 2 m with its default distances on the first point of each
# height of Topography.las, 46,779 points: no two are equal, so that lasR's
# result does not depend on their order.
#
# Covers: spikefree (ST-16)
# Golden: yes
# Deviations: none
pipeline <- reader() + spikefree(2, ofile = out("spikefree.tif"))
on <- fixture("heights", "topography.laz")
with <- list(ncores = sequential())
