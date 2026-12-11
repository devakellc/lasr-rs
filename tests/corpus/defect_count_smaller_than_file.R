# summarise on the synthetic file defects/count_smaller_than_file.las.
#
# Covers: header defects (IO-24, V27, V28), errors without a crash (EN-42)
# Golden: yes
# Deviations: none
pipeline <- reader() + summarise()
on <- fixture("synthetic", "defects", "count_smaller_than_file.las")
with <- list(ncores = sequential())
