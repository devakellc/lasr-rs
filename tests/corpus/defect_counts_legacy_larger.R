# summarise on the synthetic file defects/counts_legacy_larger.las.
#
# Covers: header defects (IO-24, V27, V28), errors without a crash (EN-42)
# Golden: yes
# Deviations: none
pipeline <- reader() + summarise()
on <- fixture("synthetic", "defects", "counts_legacy_larger.las")
with <- list(ncores = sequential())
