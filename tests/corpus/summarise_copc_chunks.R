# summarise with metrics on the synthetic COPC file cut into 16 m chunks.
#
# Covers: by-grid chunks on a COPC source (DM-18, V12)
# Golden: yes
# Deviations: none
pipeline <- reader() + summarise(metrics = c("count", "z_max"))
on <- fixture("synthetic", "pdrf6", "dataset.copc.laz")
with <- list(ncores = sequential(), chunk = 16)
