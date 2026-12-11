# summarise on the synthetic file defects/counts_legacy_smaller.las.
#
# Covers: header defects (IO-24, V27, V28), errors without a crash (EN-42)
# Golden: yes
# Deviations: V27: the points counted, 60 in lasR, 100 in lasr-rs
# [/0/summary/npoints, /0/summary/nsingle, /0/summary/nwithheld,
# /0/summary/nsynthetic, /0/summary/npoints_per_return,
# /0/summary/npoints_per_class, /0/summary/z_histogram,
# /0/summary/i_histogram, /0/summary/density, /0/summary/pulse_density]
pipeline <- reader() + summarise()
on <- fixture("synthetic", "defects", "counts_legacy_smaller.las")
with <- list(ncores = sequential())
