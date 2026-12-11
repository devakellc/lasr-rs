# summarise on the synthetic file defects/counts_legacy_smaller.las.
#
# Covers: header defects (IO-24, V27, V28), errors without a crash (EN-42)
# Golden: yes
# Deviations: V27: the points counted, 60 in lasR, 100 in lasr-rs
pipeline <- reader() + summarise()
on <- fixture("synthetic", "defects", "counts_legacy_smaller.las")
with <- list(ncores = sequential())
