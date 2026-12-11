# summarise on the synthetic file defects/count_larger_than_file.las.
#
# Covers: header defects (IO-24, V27, V28), errors without a crash (EN-42)
# Expect: error, "'end-of-file' after 100 of 150 points"
# Deviations: none
pipeline <- reader() + summarise()
on <- fixture("synthetic", "defects", "count_larger_than_file.las")
with <- list(ncores = sequential())
