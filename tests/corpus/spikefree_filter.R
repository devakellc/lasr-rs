# spikefree() of 2 m from the first returns alone, on the cloud of
# spikefree_distinct, whose heights all differ.
#
# Covers: the filter of spikefree (EN-29, ST-16)
# Golden: yes
# Deviations: none
pipeline <- reader() + spikefree(2, filter = keep_first(), ofile = out("spikefree.tif"))
on <- fixture("heights", "topography.laz")
with <- list(ncores = sequential())
