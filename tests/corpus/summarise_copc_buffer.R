# summarise with metrics on the synthetic COPC file cut into 16 m chunks with
# a buffer of 2 m: an octree source with a buffer.
#
# Covers: buffers on a COPC source (EN-15, DM-23, IO-34)
# Golden: yes
# Deviations: none
pipeline <- reader() + summarise(metrics = c("count", "z_max"))
on <- fixture("synthetic", "pdrf6", "dataset.copc.laz")
with <- list(ncores = sequential(), chunk = 16, buffer = 2)
