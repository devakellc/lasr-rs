# summarise on the synthetic file defects/counts_legacy_larger.laz, the LAZ
# twin of defects/counts_legacy_larger.las in 10 chunks of 10 points.
#
# Covers: header defects of a LAZ file (IO-24, V27), errors without a crash
# (EN-42)
# Golden: yes
# Shows: lasR reads the legacy count, 100, without a warning, as for the LAS
# file; PDAL reads the 64-bit count, 60
# Deviations: none
pipeline <- reader() + summarise()
on <- fixture("synthetic", "defects", "counts_legacy_larger.laz")
with <- list(ncores = sequential())
