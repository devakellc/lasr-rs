# summarise on the synthetic file defects/counts_legacy_smaller.laz, the LAZ
# twin of defects/counts_legacy_smaller.las in 10 chunks of 10 points.
#
# Covers: header defects of a LAZ file (IO-24, V27), errors without a crash
# (EN-42)
# Golden: yes
# Shows: lasR reads the legacy count, 60, without a warning, as for the LAS
# file; PDAL reads the 64-bit count, 100 (V27)
# Deviations: V27: the points counted, 60 in lasR, 100 in lasr-rs, the count
# that the chunk table allows [/0/summary/npoints, /0/summary/nsingle,
# /0/summary/nwithheld, /0/summary/nsynthetic, /0/summary/npoints_per_return,
# /0/summary/npoints_per_class, /0/summary/z_histogram,
# /0/summary/i_histogram, /0/summary/density, /0/summary/pulse_density]
pipeline <- reader() + summarise()
on <- fixture("synthetic", "defects", "counts_legacy_smaller.laz")
with <- list(ncores = sequential())
