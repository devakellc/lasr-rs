# summarise on the synthetic file defects/extrabytes_unbacked.las.
#
# Covers: header defects (IO-24, V27, V28), errors without a crash (EN-42)
# Golden: yes
# Deviations: none
pipeline <- reader() + summarise()
on <- fixture("synthetic", "defects", "extrabytes_unbacked.las")
with <- list(ncores = sequential())
