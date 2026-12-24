# spikefree() at 1 m with its default distances.
#
# Covers: spikefree (ST-16)
# Golden: yes
# Deviations: none
pipeline <- reader() + spikefree(1, ofile = out("spikefree.tif"))
on <- large("lasr", "MixedConifer.las")
with <- list(ncores = sequential())
