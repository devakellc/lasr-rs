# spikefree() at 1 m with its default distances. All but 236 of the 37,657
# points share their height with another, and lasR leaves their order open:
# tests/golden/README.md gives the tolerance.
#
# Covers: spikefree (ST-16)
# Golden: yes
# Deviations: none
pipeline <- reader() + spikefree(1, ofile = out("spikefree.tif"))
on <- large("lasr", "MixedConifer.las")
with <- list(ncores = sequential())
