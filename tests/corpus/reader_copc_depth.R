# The synthetic COPC file read down to depth 0 only.
#
# Covers: depth limit on COPC (FX-6, IO-35)
# Golden: yes
# Deviations: none
pipeline <- reader(depth = 0) + summarise()
on <- fixture("synthetic", "pdrf6", "dataset.copc.laz")
with <- list(ncores = sequential())
